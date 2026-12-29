//! Which archives of a shared archive directory belong to this repository: the index decides, for
//! the report and for every command, before the lock and under it.

use std::cell::RefCell;
use std::fs::FileTimes;
use std::process::Command;
use std::rc::Rc;
use std::time::{Duration, UNIX_EPOCH};

use super::super::render_text;
use super::archive::{owner, read_index, readable, repository_of, Owner, Readable};
use super::*;
use crate::forge::{Forge, GhLocation, GhRunner, SystemEnviron};
use crate::git::{SystemGit, Timeout};
use crate::temp::SystemTempRoot;
use crate::testdir::TestDir;

/// 2026-11-01T12:00:00Z in microseconds.
const NOW: i64 = 1_793_534_400_000_000;
const DAY: u64 = 86_400;
const BY_HAND: &str = "compare the archive with the repository by hand; nothing was removed";
const OTHER_ROOT: &str = "use another --archive-root for this repository; nothing was removed";

type Refused = (String, String, String);

fn refused(code: &str, message: &str, step: &str) -> Refused {
    (code.into(), message.into(), step.into())
}

fn foreign(name: &str, them: &str, us: &str) -> Refused {
    let message = format!("{name}.tar.zst belongs to {them} by index.jsonl, not to {us}");
    refused("archive_foreign", &message, OTHER_ROOT)
}

fn unproven(name: &str, us: &str, why: &str) -> Refused {
    let message = format!("index.jsonl does not show that {name}.tar.zst belongs to {us}: {why}");
    refused("archive_unproven", &message, BY_HAND)
}

fn url(repository: &str, number: u32) -> Value {
    json!(format!("https://github.com/{repository}/pull/{number}"))
}

/// An index line as `archive` writes it.
fn line(id: &str, url: &Value) -> String {
    let line = json!({"archived_at": "2026-09-01T00:00:00Z", "bytes": 3, "files": 1,
        "pull_request": {"number": 7, "url": url}, "work_item_id": id});
    format!("{line}\n")
}

/// A repository whose `origin` and pull requests name `name`. `login-page` is finished, `new-1`
/// to `new-3` are recent and `busy` is open.
struct Repo<'a> {
    archives: &'a Path,
    root: PathBuf,
    /// What the forge names; `None` when it cannot be asked.
    pulls: Rc<RefCell<Option<String>>>,
}

impl GhRunner for Repo<'_> {
    fn run(&self, argv: &[Value], _: Timeout) -> Result<String, PythonError> {
        if argv[1] != "pr" {
            return Ok(r#"{"isInOrganization":false}"#.into());
        }
        match &*self.pulls.borrow() {
            Some(name) => Ok(json!([{"number": 7, "url": url(name, 7), "state": "MERGED",
                "headRefOid": "a".repeat(40)}])
            .to_string()),
            None => Err(PythonError::workflow("ForgeUnavailableError", "no answer")),
        }
    }
}

fn git(root: &Path, args: &[&str]) {
    let done = Command::new("git").args(args).current_dir(root).output();
    let done = done.unwrap();
    assert!(done.status.success(), "{done:?}");
}

fn set_origin(root: &Path, name: &str) {
    let origin = format!("https://github.com/{name}.git");
    git(root, &["config", "remote.origin.url", &origin]);
}

impl<'a> Repo<'a> {
    fn new(base: &'a Path, folder: &str, name: &str) -> Self {
        let root = base.join(folder);
        let done = |day: u32| {
            json!({"phase": "MILESTONE_COMPLETE", "last_transition": format!("2026-08-{day:02}"),
                "reviewed_implementation_head": format!("{day:040x}")})
        };
        let state = root.join("docs/ai-workflow/WORKFLOW_STATE.json");
        fs::create_dir_all(state.parent().unwrap()).unwrap();
        let items = json!({"login-page": done(1), "new-1": done(2), "new-2": done(3),
            "new-3": done(4), "busy": {"phase": "IMPLEMENTING"}});
        fs::write(state, json!({ "work_items": items }).to_string()).unwrap();
        fs::create_dir_all(root.join(".ai-review/login-page")).unwrap();
        fs::write(root.join(".ai-review/login-page/a"), "abc").unwrap();
        git(&root, &["init", "-q"]);
        set_origin(&root, name);
        Repo {
            archives: base,
            root,
            pulls: Rc::new(RefCell::new(Some(name.into()))),
        }
    }

    fn with_context<T>(&self, body: impl FnOnce(&ReportContext<'_>) -> T) -> T {
        let resolve = |_: &Path| {
            Ok(GhLocation {
                path: "/usr/bin/gh".into(),
                sha256: "0".repeat(64),
            })
        };
        body(&ReportContext {
            forge: Forge {
                git: &SystemGit::default(),
                temp: &SystemTempRoot,
                environ: &SystemEnviron,
            },
            run: self,
            resolve: Some(&resolve),
            platform_ok: true,
        })
    }

    fn command(
        &self,
        apply: bool,
        body: impl FnOnce(&ReportContext<'_>, &ApplyOptions<'_>) -> Result<Value, ReportError>,
    ) -> Result<Value, Refused> {
        let options = ApplyOptions {
            archive_root: self.archives,
            now: NOW,
            apply,
            zstd: None,
        };
        self.with_context(|context| body(context, &options))
            .map_err(|error| match error {
                ReportError::Refused(e) => (e.code, e.message, e.next_step),
                ReportError::Python(e) => panic!("not a refusal: {e:?}"),
            })
    }

    fn archive(&self, apply: bool) -> Result<Value, Refused> {
        self.command(apply, |context, options| {
            archive_item(context, &self.root, "login-page", options)
        })
    }

    fn remove(&self, apply: bool) -> Result<Value, Refused> {
        self.command(apply, |context, options| {
            remove_item(context, &self.root, "login-page", options)
        })
    }

    fn prune(&self, ids: &[&str], apply: bool) -> Result<Value, Refused> {
        let ids: Vec<_> = ids.iter().map(|id| id.to_string()).collect();
        self.command(apply, |context, options| {
            prune_archives(context, &self.root, &ids, DEFAULT_TTL_DAYS, options)
        })
    }

    fn report(&self) -> Value {
        let report = self.command(false, |context, options| {
            let options = ReportOptions {
                archive_root: options.archive_root,
                ttl_days: DEFAULT_TTL_DAYS,
                now: NOW,
                review_root: None,
            };
            build_report(context, &self.root, &options)
        });
        report.unwrap()
    }
}

/// The archive directory of every repository with the name `app` below `base`.
struct Store(TestDir);

impl Store {
    fn new(tag: &str) -> Self {
        let store = Store(TestDir::new(tag));
        fs::create_dir(store.dir()).unwrap();
        store
    }

    fn dir(&self) -> PathBuf {
        self.0.join("app")
    }

    fn file(&self, id: &str) -> PathBuf {
        self.dir().join(format!("{id}.tar.zst"))
    }

    fn index(&self, text: &str) {
        fs::write(self.dir().join(INDEX), text).unwrap();
    }

    fn age(&self, id: &str, days: u64) {
        let modified = UNIX_EPOCH + Duration::from_secs(NOW as u64 / 1_000_000 - days * DAY);
        let file = fs::OpenOptions::new().write(true).open(self.file(id));
        let times = FileTimes::new().set_modified(modified);
        file.unwrap().set_times(times).unwrap();
    }

    /// A file of 40 days in the place of an archive; only `remove` and `archive` read one.
    fn place(&self, id: &str) {
        fs::write(self.file(id), "abc").unwrap();
        self.age(id, 40);
    }

    /// Every archive, the index and what lies in `.removing`.
    fn contents(&self) -> Vec<(PathBuf, Vec<u8>)> {
        let mut seen = Vec::new();
        let mut open = vec![self.dir()];
        while let Some(dir) = open.pop() {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    open.push(path);
                } else {
                    seen.push((path.clone(), fs::read(path).unwrap()));
                }
            }
        }
        seen.sort();
        seen
    }
}

/// Runs `body` with `action` at the first `step` of the command.
fn at_step<T>(step: &'static str, action: impl Fn() + 'static, body: impl FnOnce() -> T) -> T {
    let seen = Rc::new(std::cell::Cell::new(0));
    let count = seen.clone();
    let probe = move |now: &str| {
        if now == step {
            count.set(count.get() + 1);
            if count.get() == 1 {
                action();
            }
        }
        Ok(())
    };
    let result = with_probe(Box::new(probe), body);
    assert!(seen.get() > 0, "{step} was not reached");
    result
}

#[test]
fn only_the_whole_address_of_a_pull_request_names_a_repository() {
    for (address, named) in [
        ("https://github.com/owner/app/pull/7", Some("owner/app")),
        (
            "https://github.com/O_w.n-er/App/pull/70",
            Some("O_w.n-er/App"),
        ),
        ("https://github.com/pull/pull/pull/7", Some("pull/pull")),
        ("https://github.com/other/app/pull/1?x=owner/app", None),
        (
            "https://github.com/other/app/pull/1#/owner/app/pull/1",
            None,
        ),
        ("https://github.com/owner/app/pull/7/files", None),
        ("https://github.com/owner/app/pull/", None),
        ("https://github.com/owner/app/pull/7\n", None),
        ("https://github.com/owner/app\n/pull/7", None),
        ("https://github.com/owner/app/pull/\u{0667}", None),
        ("https://github.com/owner/app/issues/7", None),
        ("https://github.com/owner/pull/7", None),
        ("https://github.com/a/owner/app/pull/7", None),
        ("https://github.com.example.org/owner/app/pull/7", None),
        ("http://github.com/owner/app/pull/7", None),
        (" https://github.com/owner/app/pull/7", None),
        ("owner/app", None),
        ("", None),
    ] {
        assert_eq!(repository_of(&json!(address)), named, "{address:?}");
    }
    for other in [
        json!(null),
        json!(7),
        json!(["https://github.com/owner/app/pull/7"]),
    ] {
        assert_eq!(repository_of(&other), None, "{other}");
    }
}

#[test]
fn an_archive_is_ours_when_every_line_for_its_id_names_us() {
    let store = Store::new("owners-lines");
    let dir = File::open(store.dir()).unwrap();
    let read = |text: &str| -> Readable {
        store.index(text);
        readable(read_index(&dir))
    };
    let judge = |text: &str| owner(&read(text), "item", Some("owner/app"));
    let ours = line("item", &url("owner/app", 7));
    let theirs = line("item", &url("other/app", 7));
    let none = || Owner::Unproven("no line".into());
    let no_url = || Owner::Unproven("no pull request URL".into());
    let them = || Owner::Foreign("other/app".into());

    assert_eq!(judge(&ours), Owner::Ours);
    assert_eq!(judge(&line("item", &url("OWNER/App", 7))), Owner::Ours);
    // two pull requests of one item, both here
    let second = line("item", &url("owner/app", 8));
    assert_eq!(judge(&format!("{ours}{second}")), Owner::Ours);
    let unknown = r#"{"work_item_id":"item","later":{"a":1.5},"pull_request":{"url":"https://github.com/owner/app/pull/7","x":[]}}"#;
    assert_eq!(judge(&format!("{unknown}\n")), Owner::Ours);

    assert_eq!(judge(&theirs), them());
    assert_eq!(
        judge(&line("item", &url("owner/other", 7))),
        Owner::Foreign("owner/other".into())
    );
    let no_address = line("item", &json!(null));
    for lines in [[&ours, &theirs], [&theirs, &ours], [&no_address, &theirs]] {
        assert_eq!(judge(&lines.map(String::as_str).concat()), them());
    }

    assert_eq!(judge(""), none());
    assert_eq!(judge(&line("Item", &url("owner/app", 7))), none());
    assert_eq!(judge(&line("item\n", &url("owner/app", 7))), none());
    for line in [
        no_address.clone(),
        "{\"work_item_id\":\"item\"}\n".into(),
        "{\"work_item_id\":\"item\",\"pull_request\":\"https://github.com/owner/app/pull/7\"}\n"
            .into(),
        format!("{ours}{no_address}"),
        line(
            "item",
            &json!("https://github.com/other/app/pull/1?x=owner/app"),
        ),
    ] {
        assert_eq!(judge(&line), no_url(), "{line}");
    }

    let unusable = |why: &str| Owner::Unproven(format!("index cannot be used: {INDEX} {why}"));
    let not_object = |number: u32| {
        Owner::Unproven(format!(
            "index cannot be used: line {number} of {INDEX} is not a JSON object"
        ))
    };
    assert_eq!(
        judge(ours.trim_end()),
        unusable("does not end in a newline (a half line)")
    );
    assert_eq!(judge(&format!("{ours}[]\n")), not_object(2));
    for twice in [
        r#"{"work_item_id":"other","work_item_id":"item","pull_request":{"url":"https://github.com/owner/app/pull/7"}}"#,
        r#"{"work_item_id":"item","pull_request":{"url":"https://github.com/other/app/pull/7","url":"https://github.com/owner/app/pull/7"}}"#,
    ] {
        assert_eq!(judge(&format!("{twice}\n")), not_object(1), "{twice}");
    }

    let index = read(&ours);
    let nameless = "the item's pull request has no address on github.com";
    assert_eq!(
        owner(&index, "item", None),
        Owner::Unproven(nameless.into())
    );
    fs::remove_file(store.dir().join(INDEX)).unwrap();
    assert_eq!(
        owner(&readable(read_index(&dir)), "item", Some("owner/app")),
        none()
    );
    std::os::unix::fs::symlink("app.jsonl", store.dir().join(INDEX)).unwrap();
    let linked = owner(&readable(read_index(&dir)), "item", Some("owner/app"));
    assert_eq!(
        linked,
        unusable("is a symlink, a directory or not an ordinary file")
    );
}

/// Class and `prunable` by id.
fn classes(report: &Value) -> Vec<(&str, &str, bool)> {
    cli_array(&report["archives"])
        .iter()
        .map(|row| {
            let id = cli_text(&row["work_item_id"]);
            (id, cli_text(&row["item"]), row["prunable"] == true)
        })
        .collect()
}

#[test]
fn the_report_classes_an_archive_by_the_index() {
    let store = Store::new("owners-report");
    let repo = Repo::new(&store.0, "ours", "owner/app");
    for id in ["busy", "login-page", "new-1", "older", "Not An Id"] {
        store.place(id);
    }
    let finished = |report: &Value| {
        let row = &report["finished"][0];
        assert_eq!(row["work_item_id"], "login-page");
        let archive = &row["archive"];
        [
            &archive["present"],
            &archive["readable"],
            &archive["prunable"],
        ]
        .map(|v| v == true)
    };
    let both = |repository: &str| {
        ["login-page", "older"]
            .map(|id| line(id, &url(repository, 7)))
            .concat()
    };
    // Items at work and the kept recent ones keep their class, whatever the index says.
    let with = |class: &'static str, own: [&'static str; 2]| {
        let prunable = class.is_empty();
        let class = |own: &'static str| if class.is_empty() { own } else { class };
        vec![
            ("Not An Id", "other", true),
            ("busy", "open", true),
            ("login-page", class(own[0]), prunable),
            ("new-1", "recent", true),
            ("older", class(own[1]), prunable),
        ]
    };
    let own = ["finished", "other"];

    store.index(&both("Owner/APP"));
    let report = repo.report();
    assert_eq!(classes(&report), with("", own));
    assert_eq!(finished(&report), [true, true, true]);
    assert_eq!(report["totals"]["prunable"], 5);
    assert!(report.get("index_problem").is_none());

    let half = both("owner/app").trim_end().to_owned();
    for (text, class, problem) in [
        (both("other/app"), "foreign", None),
        (String::new(), "unproven", None),
        (
            ["login-page", "older"]
                .map(|id| line(id, &json!(null)))
                .concat(),
            "unproven",
            None,
        ),
        (
            half,
            "unproven",
            Some("index.jsonl does not end in a newline (a half line)"),
        ),
    ] {
        store.index(&text);
        let report = repo.report();
        assert_eq!(classes(&report), with(class, own), "{text}");
        assert_eq!(finished(&report), [false, false, false], "{text}");
        assert_eq!(report["totals"]["prunable"], 3, "{text}");
        assert_eq!(report["totals"]["archives"], 5, "{text}");
        assert_eq!(
            report.get("index_problem"),
            problem.map(Value::from).as_ref()
        );
        // the reader of the report still has the whole of it
        assert_eq!(report["complete"], true, "{text}");
        assert_eq!(report["read_errors"], json!([]), "{text}");
        let shown = render_text(&report);
        assert!(shown.contains(&format!("; archive {class}\n")), "{shown}");
        let sentence = problem.map(|problem| {
            format!(
                "\nThe index cannot be used, so no archive of a work item is prunable: {problem}\n"
            )
        });
        assert_eq!(
            shown.contains("The index cannot be used"),
            problem.is_some()
        );
        assert!(shown.contains(&sentence.unwrap_or_default()), "{shown}");
    }

    // The pull request names the repository of a finished item, `origin` that of another id.
    store.index(&both("owner/app"));
    *repo.pulls.borrow_mut() = Some("moved/app".into());
    let report = repo.report();
    let class = |id: &str| classes(&report).into_iter().find(|row| row.0 == id);
    assert_eq!(class("login-page").unwrap().1, "foreign");
    assert_eq!(class("older").unwrap().1, "other");
}

#[test]
fn prune_refuses_an_archive_that_the_index_does_not_give_us() {
    let store = Store::new("owners-prune");
    let repo = Repo::new(&store.0, "ours", "owner/app");
    let us = "owner/app";
    let ours = |id: &str| line(id, &url(us, 7));
    for id in ["login-page", "older", "busy", "new-1"] {
        store.place(id);
    }
    let refuses = |ids: &[&str], expected: Refused| {
        let before = store.contents();
        for apply in [false, true] {
            assert_eq!(repo.prune(ids, apply), Err(expected.clone()), "{ids:?}");
            assert_eq!(store.contents(), before, "{ids:?}");
        }
    };
    for id in ["login-page", "older"] {
        let theirs = line(id, &url("other/app", 7));
        store.index(&theirs);
        refuses(&[id], foreign(id, "other/app", us));
        store.index(&format!("{}{theirs}", ours(id)));
        refuses(&[id], foreign(id, "other/app", us));
        store.index("");
        refuses(&[id], unproven(id, us, "no line"));
        store.index(&line(id, &json!(null)));
        refuses(&[id], unproven(id, us, "no pull request URL"));
        store.index(&format!("{}half", ours(id)));
        let why = "index cannot be used: index.jsonl does not end in a newline (a half line)";
        refuses(&[id], unproven(id, us, why));
    }

    // whose it is comes before how old it is
    store.age("older", 2);
    store.index(&line("older", &url("other/app", 7)));
    refuses(&["older"], foreign("older", "other/app", us));
    store.index(&ours("older"));
    let young = "older.tar.zst is 2 days old, not above the time to live of 30 days";
    let wait = "it becomes prunable when it is older than the time to live";
    refuses(&["older"], refused("not_prunable", young, wait));
    store.age("older", 40);

    // one bad name stops the run before anything is removed
    refuses(
        &["login-page", "older"],
        unproven("login-page", us, "no line"),
    );

    // an item at work or kept as recent has its own refusal
    for (id, class) in [("busy", "open"), ("new-1", "recent")] {
        let why = format!("{id} is {class}: its archive may be the only copy of its review folder");
        let step = "wait until the report classes the item `finished`";
        refuses(&[id], refused("item_not_finished", &why, step));
    }

    store.index(&format!("{}{}", ours("login-page"), ours("older")));
    let done = repo.prune(&["login-page", "older"], true).unwrap();
    assert_eq!(done["result"]["removed"], json!(["login-page", "older"]));
    assert!(!store.file("login-page").exists() && !store.file("older").exists());
}

#[test]
fn prune_asks_again_under_the_lock_whose_an_archive_is() {
    let store = Store::new("owners-prune-lock");
    let repo = Repo::new(&store.0, "ours", "owner/app");
    let us = "owner/app";
    let index = store.dir().join(INDEX);
    let both = |repository: &str| {
        ["login-page", "older"]
            .map(|id| line(id, &url(repository, 7)))
            .concat()
    };
    store.place("login-page");
    store.place("older");
    let refuses = |id: &str, change: Box<dyn Fn()>, expected: Refused| {
        store.index(&both(us));
        set_origin(&repo.root, us);
        *repo.pulls.borrow_mut() = Some(us.into());
        assert!(repo.prune(&[id], false).is_ok());
        let result = at_step("prune.recheck", change, || repo.prune(&[id], true));
        assert_eq!(result, Err(expected), "{id}");
        assert!(store.file("login-page").exists() && store.file("older").exists());
    };
    let write = |text: String| {
        let index = index.clone();
        Box::new(move || fs::write(&index, &text).unwrap())
    };
    for id in ["login-page", "older"] {
        refuses(id, write(both("other/app")), foreign(id, "other/app", us));
        let added = both(us) + &line(id, &url("other/app", 9));
        refuses(id, write(added), foreign(id, "other/app", us));
        refuses(id, write(String::new()), unproven(id, us, "no line"));
        let why = "index cannot be used: line 1 of index.jsonl is not a JSON object";
        refuses(id, write("7\n".into()), unproven(id, us, why));
    }

    // `origin` names another repository now, and the index too
    let root = repo.root.clone();
    let moved = move || set_origin(&root, "moved/app");
    refuses(
        "older",
        Box::new(moved.clone()),
        foreign("older", us, "moved/app"),
    );
    let lines = write(both("moved/app"));
    let change = Box::new(move || {
        moved();
        lines();
    });
    refuses("older", change, foreign("older", "moved/app", us));
}

#[test]
fn prune_asks_the_forge_again_for_a_finished_item() {
    let store = Store::new("owners-prune-forge");
    let us = "owner/app";
    let repo = Repo::new(&store.0, "ours", us);
    store.place("login-page");
    store.index(&line("login-page", &url(us, 7)));
    let prune = |now: Option<&'static str>| {
        *repo.pulls.borrow_mut() = Some(us.into());
        let pulls = Rc::clone(&repo.pulls);
        let change = move || *pulls.borrow_mut() = now.map(str::to_owned);
        at_step("prune.recheck", change, || {
            repo.prune(&["login-page"], true)
        })
    };
    assert_eq!(
        prune(Some("moved/app")),
        Err(foreign("login-page", us, "moved/app"))
    );
    let why = "its pull request could not be read again (query_failed:forge_unavailable)";
    assert_eq!(prune(None), Err(unproven("login-page", us, why)));
    assert!(store.file("login-page").exists());
    assert!(prune(Some("Owner/App")).is_ok());
    assert!(!store.file("login-page").exists());
}

/// `origin` still has a former name, and the pull request the present one.
#[test]
fn a_finished_item_belongs_to_the_repository_of_its_pull_request() {
    let store = Store::new("owners-renamed");
    let repo = Repo::new(&store.0, "ours", "former/app");
    *repo.pulls.borrow_mut() = Some("present/app".into());
    store.place("login-page");
    store.index(&line("login-page", &url("former/app", 7)));
    let expected = foreign("login-page", "former/app", "present/app");
    assert_eq!(repo.prune(&["login-page"], true), Err(expected.clone()));
    assert_eq!(repo.remove(true), Err(expected));
    store.index(&line("login-page", &url("present/app", 7)));
    assert!(repo.prune(&["login-page"], true).is_ok());
}

#[test]
fn remove_refuses_an_equal_archive_that_the_index_does_not_give_us() {
    let store = Store::new("owners-remove");
    let repo = Repo::new(&store.0, "ours", "owner/app");
    let us = "owner/app";
    repo.archive(true).unwrap();
    let own = fs::read_to_string(store.dir().join(INDEX)).unwrap();
    let folder = repo.root.join(".ai-review/login-page");
    let theirs = line("login-page", &url("other/app", 7));
    let scenes = [
        (theirs.clone(), foreign("login-page", "other/app", us)),
        (
            format!("{own}{theirs}"),
            foreign("login-page", "other/app", us),
        ),
        (
            line("login-page", &json!(null)),
            unproven("login-page", us, "no pull request URL"),
        ),
    ];
    for (text, expected) in &scenes {
        store.index(text);
        let before = store.contents();
        for apply in [false, true] {
            assert_eq!(repo.remove(apply), Err(expected.clone()), "{text}");
            assert_eq!(store.contents(), before, "{text}");
            assert_eq!(fs::read(folder.join("a")).unwrap(), b"abc");
        }
        // the same change after the preview
        store.index(&own);
        let index = store.dir().join(INDEX);
        let text = text.clone();
        let change = move || fs::write(&index, &text).unwrap();
        let result = at_step("remove.reselect", change, || repo.remove(true));
        assert_eq!(result, Err(expected.clone()));
        assert_eq!(fs::read(folder.join("a")).unwrap(), b"abc");
    }

    // what an earlier run moved aside stays there, and the refusal says where
    let left = store.dir().join(".removing/login-page");
    fs::create_dir(left.parent().unwrap()).unwrap();
    fs::rename(&folder, &left).unwrap();
    for (text, expected) in &scenes {
        store.index(text);
        let shown = path_text(&py_realpath(&left).unwrap());
        let (code, message, step) = expected.clone();
        let step = format!("{step}; an earlier run's leftover is untouched in {shown}; once this is resolved, run `remove login-page --apply` again");
        assert_eq!(repo.remove(true), Err((code, message, step)));
        assert_eq!(fs::read(left.join("a")).unwrap(), b"abc");
    }

    store.index(&own);
    assert_eq!(repo.remove(true).unwrap()["result"]["removed"], true);
    assert!(!left.exists());
}

#[test]
fn remove_refuses_when_the_forge_names_another_repository_under_the_lock() {
    let store = Store::new("owners-remove-forge");
    let us = "owner/app";
    let repo = Repo::new(&store.0, "ours", us);
    repo.archive(true).unwrap();
    let own = fs::read_to_string(store.dir().join(INDEX)).unwrap();
    let index = store.dir().join(INDEX);
    for (text, them, now) in [
        (own.clone(), us, "moved/app"),
        (line("login-page", &url("moved/app", 7)), "moved/app", us),
    ] {
        store.index(&own);
        *repo.pulls.borrow_mut() = Some(us.into());
        let (index, pulls) = (index.clone(), Rc::clone(&repo.pulls));
        let change = move || {
            fs::write(&index, &text).unwrap();
            *pulls.borrow_mut() = Some("moved/app".into());
        };
        let result = at_step("remove.reselect", change, || repo.remove(true));
        assert_eq!(result, Err(foreign("login-page", them, now)));
        assert!(repo.root.join(".ai-review/login-page/a").exists());
    }
}

/// Two repositories with one name and one archive directory, both with a finished `login-page`.
#[test]
fn two_repositories_of_one_name_leave_each_others_archives_alone() {
    for (first, second) in [("alice/app", "bob/app"), ("bob/app", "alice/app")] {
        let store = Store::new("owners-two");
        let one = Repo::new(&store.0, "one", first);
        let two = Repo::new(&store.0, "two", second);
        one.archive(true).unwrap();
        one.remove(true).unwrap();
        store.age("login-page", 90);
        let kept = store.contents();

        let report = two.report();
        assert_eq!(classes(&report), [("login-page", "foreign", false)]);
        assert_eq!(report["totals"]["prunable"], 0);
        let expected = foreign("login-page", first, second);
        let line = format!("index.jsonl has a line for login-page from {first}");
        let elsewhere = "use another --archive-root for this repository";
        for apply in [false, true] {
            assert_eq!(two.prune(&["login-page"], apply), Err(expected.clone()));
            assert_eq!(two.remove(apply), Err(expected.clone()));
            let message = format!("login-page.tar.zst exists and {line}");
            let answer = refused("already_archived", &message, elsewhere);
            assert_eq!(two.archive(apply), Err(answer));
        }
        assert_eq!(store.contents(), kept);
        assert!(two.root.join(".ai-review/login-page/a").exists());

        assert_eq!(classes(&one.report()), [("login-page", "finished", true)]);
        let done = one.prune(&["login-page"], true).unwrap();
        assert_eq!(done["result"]["removed"], json!(["login-page"]));
        let message = format!("{line} but there is no login-page.tar.zst");
        let answer = refused("already_indexed", &message, elsewhere);
        assert_eq!(two.archive(true), Err(answer));
        assert_eq!(one.archive(false).unwrap_err().0, "already_indexed");
    }
}
