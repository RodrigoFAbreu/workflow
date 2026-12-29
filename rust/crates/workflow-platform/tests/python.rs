//! Which Python runs a script, with stand-ins that tell what a test wants. Each writes its name into
//! `asked` when it is started.

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::time::Duration;

use workflow_platform::process::{Command, Error, Interrupts};
use workflow_platform::python::{Problem, Python, Search, Unavailable, Version};

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn told(version: &str) -> String {
    format!("printf '{version}\\n%s' \"$0\"")
}

fn wrapped(path: &Path) -> String {
    format!("printf '3.13\\n%s' '{}'", path.display())
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let name = format!("wp-python-{}-{name}", std::process::id());
        let scratch = Scratch(std::env::temp_dir().canonicalize().unwrap().join(name));
        for folder in ["one", "two", "repo/bin"] {
            fs::create_dir_all(scratch.at(folder)).unwrap();
        }
        scratch
    }

    fn at(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// `sh` writes it: a child of another test could still have a descriptor of ours.
    fn program(&self, name: &str, answer: &str) -> PathBuf {
        let file = self.at(name);
        let asked = self.at("asked");
        let body = format!(
            "#!/bin/sh\necho \"${{0##*/}}\" >> '{}'\n{answer}\n",
            asked.display()
        );
        let write = "printf %s \"$2\" > \"$1\"; chmod 755 \"$1\"";
        let done = std::process::Command::new("/bin/sh")
            .args(["-c", write, "sh"])
            .args([file.as_os_str(), body.as_ref()])
            .status();
        assert!(done.unwrap().success());
        file
    }

    fn find_from(
        &self,
        entries: &[PathBuf],
        oldest: Version,
        interrupts: &Interrupts,
    ) -> Result<Python, Unavailable> {
        let path: OsString = std::env::join_paths(entries).unwrap();
        let search = Search {
            oldest,
            path: Some(&path),
            folders: &[self.at("repo")],
            limit: Duration::from_secs(if self.at("slow").exists() { 1 } else { 60 }),
        };
        let start = |program: &Path| {
            assert!(program.is_absolute(), "{program:?}");
            Command::new(program).directory("/")
        };
        search.find(start, interrupts)
    }

    fn find(&self) -> Result<Python, Unavailable> {
        let entries = [self.at("one"), self.at("two")];
        self.find_from(&entries, (3, 11), &Interrupts::never())
    }

    fn found(&self) -> (PathBuf, Version) {
        let found = self.find().unwrap();
        (found.path, found.version)
    }

    fn problem(&self) -> Problem {
        refused(self.find())
    }

    /// The names of the programs that were started, and forget them.
    fn asked(&self) -> String {
        let file = self.at("asked");
        let text = fs::read_to_string(&file).unwrap_or_default();
        let _ = fs::remove_file(file);
        text.trim_end().replace('\n', " ")
    }
}

fn refused(found: Result<Python, Unavailable>) -> Problem {
    match found {
        Err(Unavailable::Refused(problem)) => problem,
        other => panic!("{other:?}"),
    }
}

#[test]
fn python3_comes_first() {
    let scratch = Scratch::new("first");
    scratch.program("one/python3.14", &told("3.14"));
    let first = scratch.program("two/python3", &told("3.11"));
    assert_eq!(scratch.found(), (first, (3, 11)));
    assert_eq!(scratch.asked(), "python3");
}

#[test]
fn the_names_with_a_version_follow_a_missing_or_old_one_from_the_newest() {
    let scratch = Scratch::new("order");
    let mut expected = Vec::new();
    for (name, version) in [
        ("python3.11", (3, 11)),
        ("python3.12", (3, 12)),
        ("python3.13", (3, 13)),
        ("python3.14", (3, 14)),
    ] {
        let (major, minor) = version;
        let file = scratch.program(&format!("two/{name}"), &told(&format!("{major}.{minor}")));
        assert_eq!(scratch.found(), (file.clone(), version));
        expected.push(file);
    }
    scratch.asked();
    scratch.program("one/python3", &told("3.10"));
    assert_eq!(scratch.found(), (expected.pop().unwrap(), (3, 14)));
    assert_eq!(scratch.asked(), "python3 python3.14");
}

#[test]
fn a_name_proves_nothing() {
    let scratch = Scratch::new("name");
    scratch.program("one/python3.14", &told("3.10"));
    let next = scratch.program("one/python3.13", &told("3.15"));
    assert_eq!(scratch.found(), (next, (3, 15)));
    assert_eq!(scratch.asked(), "python3.14 python3.13");
}

#[test]
fn the_oldest_version_decides_which_names_are_tried() {
    let scratch = Scratch::new("oldest");
    scratch.program("one/python3", &told("3.10"));
    scratch.program("one/python3.11", &told("3.11"));
    let entries = [scratch.at("one")];
    let find = |oldest| scratch.find_from(&entries, oldest, &Interrupts::never());
    assert_eq!(
        refused(find((3, 12))).to_string(),
        "python3 is Python 3.10; there is no python3.14, python3.13 or python3.12 on the PATH"
    );
    assert_eq!(scratch.asked(), "python3");
    assert_eq!(find((3, 11)).unwrap().version, (3, 11));
}

#[test]
fn a_refusal_names_what_was_found() {
    let scratch = Scratch::new("text");
    assert_eq!(
        scratch.problem().to_string(),
        "there is no python3, python3.14, python3.13, python3.12 or python3.11 on the PATH"
    );
    scratch.program("two/python3", &told("3.10"));
    scratch.program("two/python3.12", &told("3.9"));
    assert_eq!(
        scratch.problem().to_string(),
        "python3 is Python 3.10; python3.12 is Python 3.9; there is no python3.14, python3.13 or \
         python3.11 on the PATH"
    );
}

#[test]
fn a_program_that_is_there_and_does_not_answer_ends_the_search() {
    let scratch = Scratch::new("broken");
    scratch.program("two/python3.14", &told("3.14"));
    let no_version = "did not tell its version";
    for (answer, why) in [
        ("exit 3", format!("{no_version} (exit status: 3)")),
        (
            "echo 3.14; exit 1",
            format!("{no_version} (exit status: 1)"),
        ),
        ("echo Python", format!("{no_version} (exit status: 0)")),
        (
            "printf '3.14\\n'",
            "names \"\" as its program, which cannot be used".to_owned(),
        ),
        (
            "printf '3.14\\npython3'",
            "names \"python3\" as its program, which cannot be used".to_owned(),
        ),
        (
            "printf '3.14\\n/nonexistent/x'",
            "names \"/nonexistent/x\" as its program, which cannot be used".to_owned(),
        ),
    ] {
        scratch.program("one/python3", answer);
        assert_eq!(scratch.problem().to_string(), format!("python3 {why}"));
        assert_eq!(scratch.asked(), "python3", "{answer}");
    }
    let sh = "printf '#!/nonexistent/sh\\n' > \"$1\"; chmod \"$2\" \"$1\"";
    for (mode, why) in [
        ("755", "[Errno 2] No such file or directory"),
        ("644", "[Errno 13] Permission denied"),
    ] {
        let done = std::process::Command::new("/bin/sh")
            .args(["-c", sh, "sh"])
            .arg(scratch.at("one/python3"))
            .arg(mode)
            .status();
        assert!(done.unwrap().success());
        let expected = format!("python3 cannot start: {why}");
        assert_eq!(scratch.problem().to_string(), expected);
    }
    assert_eq!(scratch.asked(), "");
}

#[test]
fn a_folder_is_no_program() {
    let scratch = Scratch::new("folder");
    fs::create_dir_all(scratch.at("one/python3")).unwrap();
    std::os::unix::fs::symlink("python3", scratch.at("one/python3.13")).unwrap();
    let missing =
        "there is no python3, python3.14, python3.13, python3.12 or python3.11 on the PATH";
    assert_eq!(scratch.problem().to_string(), missing);
    let second = scratch.program("two/python3", &told("3.12"));
    assert_eq!(scratch.found(), (second.clone(), (3, 12)));
    // A file that cannot be executed is there, also through a link.
    fs::remove_file(second).unwrap();
    fs::write(scratch.at("file"), "").unwrap();
    std::os::unix::fs::symlink("../file", scratch.at("two/python3")).unwrap();
    let problem = scratch.problem().to_string();
    assert_eq!(
        problem,
        "python3 cannot start: [Errno 13] Permission denied"
    );
}

#[test]
fn a_program_that_is_too_slow_ends_the_search() {
    let scratch = Scratch::new("slow");
    fs::write(scratch.at("slow"), "").unwrap();
    scratch.program("one/python3", "exec sleep 60");
    scratch.program("two/python3.14", &told("3.14"));
    assert_eq!(
        scratch.problem().to_string(),
        "python3 did not tell its version within 1 seconds"
    );
    assert_eq!(scratch.asked(), "python3");
}

#[test]
fn no_program_of_the_folders_is_started() {
    let scratch = Scratch::new("inside");
    for name in ["python3", "python3.14"] {
        scratch.program(&format!("repo/bin/{name}"), &told("3.14"));
        symlink(
            scratch.at("repo/bin").join(name),
            scratch.at("one").join(name),
        )
        .unwrap();
    }
    symlink(scratch.at("repo/bin"), scratch.at("link")).unwrap();
    let inside = ["repo/bin", "one", "link", "two/../repo/bin"].map(|name| scratch.at(name));
    let mut entries = inside.to_vec();
    entries.extend(["".into(), ".".into(), "bin".into()]);
    let problem = refused(scratch.find_from(&entries, (3, 11), &Interrupts::never()));
    let expected = format!(
        "there is no python3, python3.14, python3.13, python3.12 or python3.11 on the PATH ({} is \
         not used: it lies in the repository, or its PATH entry is not absolute)",
        inside[0].join("python3").display()
    );
    assert_eq!(problem.to_string(), expected);
    assert_eq!(scratch.asked(), "");

    let outside = scratch.program("two/python3.12", &told("3.12"));
    entries.push(scratch.at("two"));
    let found = scratch.find_from(&entries, (3, 11), &Interrupts::never());
    assert_eq!(found.unwrap().path, outside);
    assert_eq!(scratch.asked(), "python3.12");
}

#[test]
fn a_program_that_leads_back_into_the_folders_is_refused() {
    let scratch = Scratch::new("back");
    let inside = scratch.program("repo/bin/python3", &told("3.13"));
    symlink(&inside, scratch.at("two/link")).unwrap();
    for named in [inside, scratch.at("two/link")] {
        scratch.program("one/python3", &wrapped(&named));
        assert!(matches!(scratch.problem(), Problem::NotUsable { .. }));
        assert_eq!(scratch.asked(), "python3");
    }
    // A link in the folders to a program outside them.
    let outside = scratch.program("two/other", "");
    symlink(&outside, scratch.at("repo/bin/venv")).unwrap();
    scratch.program("one/python3", &wrapped(&scratch.at("repo/bin/venv")));
    assert!(matches!(scratch.problem(), Problem::NotUsable { .. }));
    scratch.program("one/python3", &wrapped(&outside));
    assert_eq!(scratch.found(), (outside, (3, 13)));
}

#[test]
fn a_ctrl_c_ends_the_search() {
    let scratch = Scratch::new("ctrl-c");
    scratch.program("one/python3", &told("3.10"));
    scratch.program("one/python3.14", &told("3.14"));
    let entries = [scratch.at("one")];
    let mut seen = Vec::new();
    for check in 1.. {
        let interrupts = Interrupts::at_checks(&[check]);
        match scratch.find_from(&entries, (3, 11), &interrupts) {
            Err(Unavailable::Error(Error::Interrupted)) => seen.push(scratch.asked()),
            found => {
                assert_eq!(found.unwrap().version, (3, 14));
                break;
            }
        }
    }
    // Before the first one, and before the second one.
    assert_eq!(seen[0], "");
    assert!(seen.iter().any(|asked| asked == "python3"), "{seen:?}");
}

#[test]
fn an_error_that_is_not_the_programs_is_handed_back() {
    let scratch = Scratch::new("no-start");
    scratch.program("one/python3", &told("3.14"));
    let path = scratch.at("one").into_os_string();
    let search = Search {
        oldest: (3, 11),
        path: Some(&path),
        folders: &[],
        limit: Duration::from_secs(60),
    };
    let start = |program: &Path| Command::new(program).directory(scratch.at("none"));
    let found = search.find(start, &Interrupts::never());
    assert!(
        matches!(&found, Err(Unavailable::Error(Error::Start(_)))),
        "{found:?}"
    );
}
