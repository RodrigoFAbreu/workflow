//! What a Git command of the Controller, and a program that may start Git, get from the environment and
//! the configuration.

mod program;
mod scratch_repo;

use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use program::write_program;
use scratch_repo::{git, Folder};
use workflow_controller::gitrepo::{environ, git_environ, inherited_environ, Work};
use workflow_core::programs::{is_home_folder, repository_folders};

const SHIM: &str = env!("CARGO_BIN_EXE_workflow-controller-parity-shim");

/// The answer of one function, called with these variables of the environment.
fn ask(op: &str, args: serde_json::Value, env: &[(&str, &Path)]) -> String {
    ask_with(op, args, serde_json::json!({}), env)
}

fn ask_with(
    op: &str,
    args: serde_json::Value,
    options: serde_json::Value,
    env: &[(&str, &Path)],
) -> String {
    let mut child = Command::new(SHIM)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .envs(env.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let request = serde_json::json!({"op": op, "args": args, "kwargs": options}).to_string();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(request.as_bytes()).unwrap();
    drop(stdin);
    String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()
}

/// A repository with one commit of this subject.
fn repository(folder: &Folder, name: &str, subject: &str) -> std::path::PathBuf {
    let file = folder.write(&format!("{name}/file"), subject);
    let repo = file.parent().unwrap().to_owned();
    git(&repo, &["init", "-q", "--initial-branch=main"]);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", subject]);
    repo
}

/// The subject of `HEAD` through each of the two runners that read the target.
fn subjects(repo: &Path, env: &[(&str, &Path)]) -> [String; 2] {
    let log = ["log", "-1", "--format=%s", "HEAD"];
    [
        ask(
            "gitrepo.call",
            serde_json::json!(["commit_subject", repo, "HEAD"]),
            env,
        ),
        ask(
            "evidence.call",
            serde_json::json!(["_run_git", repo, log]),
            env,
        ),
    ]
}

#[test]
fn a_command_reads_the_repository_of_its_folder() {
    let folder = Folder::new();
    let own = repository(&folder, "own", "its own subject");
    let other = repository(&folder, "other", "another subject");
    let dot_git = other.join(".git");
    let index = dot_git.join("index");
    let objects = dot_git.join("objects");
    let settings: [&[(&str, &Path)]; 4] = [
        &[("GIT_DIR", &dot_git), ("GIT_WORK_TREE", &other)],
        &[("GIT_COMMON_DIR", &dot_git)],
        &[("GIT_INDEX_FILE", &index)],
        &[("GIT_OBJECT_DIRECTORY", &objects)],
    ];
    for env in settings {
        for answer in subjects(&own, env) {
            assert!(answer.contains("its own subject"), "{env:?}: {answer}");
        }
        let changes = serde_json::json!(["tracked_changes", own]);
        let changes = ask("gitrepo.call", changes, env);
        assert_eq!(changes, "#json\n[]", "{env:?}");
    }
}

#[test]
fn the_variables_of_a_parent_have_no_say_in_a_trailer_read() {
    let folder = Folder::new();
    let own = repository(&folder, "own", "subject\n\nKey: its own");
    let other = repository(&folder, "other", "subject\n\nKey: another");
    let dot_git = other.join(".git");
    git(&other, &["config", "trailer.separators", "="]);
    let env: &[(&str, &Path)] = &[("GIT_DIR", &dot_git)];
    for op in ["evidence.call", "gitrepo.call"] {
        let args = serde_json::json!(["commit_trailers", own, "HEAD"]);
        let answer = ask(op, args, env);
        assert!(answer.contains("its own"), "{op}: {answer}");
    }
    // A text that is in no repository is read without any setting.
    let env: &[(&str, &Path)] = &[
        ("GIT_CONFIG_COUNT", Path::new("1")),
        ("GIT_CONFIG_KEY_0", Path::new("trailer.separators")),
        ("GIT_CONFIG_VALUE_0", Path::new("=")),
    ];
    let args = serde_json::json!(["parse_trailers", "Key: its own"]);
    let answer = ask("gitrepo.call", args, env);
    assert!(answer.contains("Key: its own"), "{answer}");
}

/// The variables of a program that a landing starts for the folder `/a:b`.
fn of_a_landing(fetch: bool) -> Vec<String> {
    let run = workflow_controller::codex_worker_landing::runner(Path::new("/a:b"), fetch);
    let done = run(&["/usr/bin/env".into()]).unwrap();
    let text = String::from_utf8(done.stdout).unwrap();
    text.lines().map(str::to_owned).collect()
}

#[test]
fn a_landing_has_an_environment_of_its_own() {
    // The caller, which is this process, needs variables of Git that no landing takes.
    if std::env::var_os("GIT_DIR").is_none() {
        let done = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "a_landing_has_an_environment_of_its_own"])
            .env("GIT_DIR", "/elsewhere/.git")
            .env("GIT_INDEX_FILE", "/elsewhere/index")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&done.stdout);
        assert!(
            done.status.success() && said.contains("1 passed"),
            "{said}{}",
            String::from_utf8_lossy(&done.stderr)
        );
        return;
    }
    let own = [
        "GH_PROMPT_DISABLED=1",
        "GIT_CEILING_DIRECTORIES=/a:b",
        "GIT_CONFIG_NOSYSTEM=1",
        "GIT_NO_REPLACE_OBJECTS=1",
        "GIT_TERMINAL_PROMPT=0",
        "HOME=/a:b",
        "LC_ALL=C",
        "PATH=/usr/local/bin:/usr/bin:/bin",
    ];
    // What a landing may have besides, whatever the value.
    let more = [
        "GIT_ALLOW_PROTOCOL",
        "GIT_CONFIG_PARAMETERS",
        "GIT_OPTIONAL_LOCKS",
    ];
    let files_only = "GIT_ALLOW_PROTOCOL=file".to_owned();
    for fetch in [false, true] {
        let found = of_a_landing(fetch);
        for line in own {
            assert!(found.iter().any(|it| it == line), "{line}: {found:?}");
        }
        assert_eq!(found.contains(&files_only), fetch);
        // Nothing of the caller but what the runner names.
        let is_named = |line: &String| {
            own.contains(&line.as_str())
                || line
                    .split_once('=')
                    .is_some_and(|(name, _)| more.contains(&name))
        };
        assert!(found.iter().all(is_named), "{found:?}");
    }
}

#[test]
fn an_object_is_read_as_itself() {
    let folder = Folder::new();
    let repo = repository(&folder, "repo", "the first subject");
    let first = git(&repo, &["rev-parse", "HEAD"]);
    git(
        &repo,
        &["commit", "-q", "--amend", "-m", "the second subject"],
    );
    git(&repo, &["replace", &first, "HEAD"]);
    git(&repo, &["reset", "-q", "--soft", &first]);
    assert_eq!(
        git(&repo, &["log", "-1", "--format=%s"]),
        "the second subject"
    );
    for answer in subjects(&repo, &[]) {
        assert!(answer.contains("the first subject"), "{answer}");
    }
}

#[test]
fn a_program_of_the_settings_runs_only_for_a_change() {
    let folder = Folder::new();
    let repo = repository(&folder, "repo", "subject");
    git(&repo, &["branch", "next"]);
    let seen = folder.path().join("seen");
    let program = folder.path().join("program");
    let line = format!("#!/bin/sh\necho \"${{0##*/}}\" >> '{}'\n", seen.display());
    write_program(&program, &line);
    for hook in ["post-index-change", "post-checkout"] {
        write_program(&repo.join(".git/hooks").join(hook), &line);
    }
    git(
        &repo,
        &["config", "core.fsmonitor", program.to_str().unwrap()],
    );
    // The same content at another time makes a status write the index when it may.
    let old = fs::File::options().write(true).open(repo.join("file"));
    let old = old.unwrap();
    old.set_modified(std::time::SystemTime::UNIX_EPOCH).unwrap();

    let index = fs::read(repo.join(".git/index")).unwrap();
    for name in ["tracked_changes", "untracked_files", "head_state"] {
        ask("gitrepo.call", serde_json::json!([name, repo]), &[]);
    }
    let status = serde_json::json!(["_run_git", repo, ["status"]]);
    ask("evidence.call", status, &[]);
    assert!(!seen.exists(), "{}", fs::read_to_string(&seen).unwrap());
    assert!(fs::read(repo.join(".git/index")).unwrap() == index);

    ask(
        "gitrepo.call",
        serde_json::json!(["switch", repo, "next"]),
        &[],
    );
    let seen = fs::read_to_string(&seen).unwrap();
    assert!(seen.contains("post-checkout"), "{seen}");
}

/// The private copy of the index that a script of the Workflow reads is one of the target's own index.
#[test]
fn a_script_reads_the_index_of_its_repository() {
    let folder = Folder::new();
    let own = repository(&folder, "own", "subject");
    let other = repository(&folder, "other", "subject");
    folder.write("other/another", "");
    git(&other, &["add", "another"]);
    let index = other.join(".git/index");
    let script = "import subprocess\nprint(subprocess.check_output(['git', 'ls-files']))\n";
    let args =
        serde_json::json!(["run_in_private_copy", own, {"tools/a.py": script}, "tools/a.py", []]);
    let answer = ask("contract.call", args, &[("GIT_INDEX_FILE", &index)]);
    assert!(
        answer.contains("file") && !answer.contains("another"),
        "{answer}"
    );
}

/// What a landed commit is judged by: its trailers, tree, parents and changed files.
#[test]
fn a_commit_is_judged_by_its_own_content() {
    let folder = Folder::new();
    let repo = repository(&folder, "repo", "init");
    let base = git(&repo, &["rev-parse", "HEAD"]);
    folder.write("repo/first", "");
    git(&repo, &["add", "first"]);
    git(&repo, &["commit", "-q", "-m", "subject\n\nKey: first"]);
    let tip = git(&repo, &["rev-parse", "HEAD"]);
    let reads = [
        serde_json::json!(["commit_trailers", repo, tip]),
        serde_json::json!(["tree_of", repo, tip]),
        serde_json::json!(["commit_parents", repo, tip]),
        serde_json::json!(["diff_name_status", repo, base, tip]),
    ];
    let judge = || reads.clone().map(|args| ask("gitrepo.call", args, &[]));
    let before = judge();
    assert!(before[0].contains("first") && before[3].contains("first"));
    git(&repo, &["checkout", "-q", "--orphan", "other"]);
    folder.write("repo/second", "");
    git(&repo, &["add", "second"]);
    git(&repo, &["commit", "-q", "-m", "subject\n\nKey: second"]);
    git(&repo, &["replace", &tip, "HEAD"]);
    assert!(git(&repo, &["log", "-1", &tip]).contains("Key: second"));
    assert_eq!(judge(), before);
}

/// Variables of the caller: whether a program that starts Git gets each.
const OF_THE_CALLER: [(&str, &str, bool); 21] = [
    ("GIT_AUTHOR_NAME", "someone", true),
    ("GIT_SSH_COMMAND", "ssh -x", true),
    ("GIT_CEILING_DIRECTORIES", "/nonexistent", true),
    ("GIT_CONFIG_COUNT", "1", true),
    ("GIT_CONFIG_KEY_0", "some.key", true),
    ("GIT_CONFIG_VALUE_0", "a value", true),
    ("GIT_CONFIG_PARAMETERS", "'some.other'='1'", true),
    ("GIT_NO_REPLACE_OBJECTS", "1", true),
    ("GIT_OPTIONAL_LOCKS", "1", true),
    ("GIT_DIR", "/nonexistent/.git", false),
    ("GIT_WORK_TREE", "/nonexistent", false),
    ("GIT_COMMON_DIR", "/nonexistent/.git", false),
    ("GIT_INDEX_FILE", "/nonexistent/.git/index", false),
    ("GIT_OBJECT_DIRECTORY", "/nonexistent/.git/objects", false),
    ("GIT_NAMESPACE", "other", false),
    ("GIT_PREFIX", "sub/", false),
    ("GIT_EXEC_PATH", "/nonexistent/programs", false),
    ("GIT_EXTERNAL_DIFF", "/nonexistent/diff", false),
    ("GIT_TRACE", "0", false),
    ("GIT_EDITOR", "true", false),
    ("GIT_ANYTHING_NEW", "1", false),
];

#[test]
fn a_program_that_starts_git_gets_what_names_no_repository() {
    let folder = Folder::new();
    let own = repository(&folder, "own", "subject");
    let seen = folder.path().join("seen");
    let program = folder.path().join("program");
    write_program(
        &program,
        &format!("#!/bin/sh\nenv > '{}'\n", seen.display()),
    );
    let kept = "{\"schema_version\": 1, \"workflow_version\": \"2.12.0\", \"profile\": \"full\", \"managed\": {}}";
    folder.write("own/.workflow-manager/installation.json", kept);
    let name = program.to_str().unwrap();
    // What the Controller or the policy says itself wins, also for a variable that is not passed on.
    let calls: [(&str, serde_json::Value, serde_json::Value, &str); 3] = [
        (
            "forge.call",
            serde_json::json!(["forge.repository_identity"]),
            serde_json::json!({"gh": name}),
            "GIT_TERMINAL_PROMPT=0",
        ),
        (
            "managed.call",
            serde_json::json!(["inspect", own, name]),
            serde_json::json!({}),
            "HOME=",
        ),
        (
            "release_txn.call",
            serde_json::json!(["run_command", [name], {"GIT_TRACE": "2"}, own]),
            serde_json::json!({}),
            "GIT_TRACE=2",
        ),
    ];
    let mut env: Vec<(&str, &Path)> = vec![("GIT_TERMINAL_PROMPT", Path::new("1"))];
    let values = OF_THE_CALLER.iter();
    env.extend(values.map(|(name, value, _)| (*name, Path::new(*value))));
    for (op, args, options, own_value) in calls {
        let answer = ask_with(op, args, options, &env);
        let found = fs::read_to_string(&seen).unwrap_or_else(|_| panic!("{op}: {answer}"));
        let found: Vec<&str> = found.lines().collect();
        for (name, value, is_kept) in OF_THE_CALLER {
            let line = format!("{name}={value}");
            assert_eq!(found.contains(&line.as_str()), is_kept, "{op}: {name}");
        }
        let has_own = found.iter().any(|line| line.starts_with(own_value));
        assert!(has_own, "{op}: {own_value}");
        fs::remove_file(&seen).unwrap();
    }
}

/// Settings of the caller's environment reach every Git, and no setting starts a program in one that only
/// reads.
#[test]
fn the_settings_of_the_environment_reach_git() {
    let folder = Folder::new();
    let repo = repository(&folder, "repo", "subject");
    let seen = folder.path().join("seen");
    let program = folder.path().join("watch");
    let line = format!("#!/bin/sh\necho \"${{0##*/}}\" >> '{}'\n", seen.display());
    write_program(&program, &line);
    let parameters = format!("'core.fsmonitor={}'", program.display());
    let env = [
        ("GIT_CONFIG_COUNT", Path::new("2")),
        ("GIT_CONFIG_KEY_0", Path::new("core.fsmonitor")),
        ("GIT_CONFIG_VALUE_0", &program),
        ("GIT_CONFIG_KEY_1", Path::new("some.key")),
        ("GIT_CONFIG_VALUE_1", Path::new("of the count")),
        ("GIT_CONFIG_PARAMETERS", Path::new(&parameters)),
    ];
    let get = serde_json::json!(["_run_git", repo, ["config", "some.key"]]);
    let answer = ask("evidence.call", get, &env);
    assert!(answer.contains("of the count"), "{answer}");
    let status = serde_json::json!(["_run_git", repo, ["status"]]);
    ask("evidence.call", status, &env);
    for name in ["tracked_changes", "untracked_files", "head_state"] {
        ask("gitrepo.call", serde_json::json!([name, repo]), &env);
    }
    assert!(!seen.exists());
    // The same settings start the program for a Git of the person.
    let mut own = Command::new("git");
    let own = own.args(["-C", repo.to_str().unwrap(), "status"]).envs(env);
    assert!(own.output().unwrap().status.success() && seen.exists());
    let log = "alias.shown=log -1 --format=%s";
    let parameters = format!("'{log}'");
    let env = [("GIT_CONFIG_PARAMETERS", Path::new(&parameters))];
    let shown = serde_json::json!(["_run_git", repo, ["shown"]]);
    let answer = ask("evidence.call", shown, &env);
    assert!(answer.contains("subject"), "{answer}");
}

/// `gh` is looked up outside the repository that a call is for, whatever the working directory is.
#[test]
fn a_gh_of_the_repository_is_not_the_one_that_answers() {
    let folder = Folder::new();
    let repo = repository(&folder, "repo", "subject");
    let seen = folder.path().join("seen");
    let line = format!(
        "#!/bin/sh\necho \"$0\" >> '{}'\necho '[]'\n",
        seen.display()
    );
    let (inside, outside) = (repo.join("bin"), folder.path().join("out"));
    for place in [&inside, &outside] {
        fs::create_dir(place).unwrap();
        write_program(&place.join("gh"), &line);
    }
    let options = serde_json::json!({"vet_root": repo});
    let (inside, outside) = (inside.display(), outside.display());
    let list = serde_json::json!(["forge.list_prs", "topic"]);
    let path = format!("{inside}:bin:{outside}:/usr/bin:/bin");
    let answer = ask_with(
        "forge.call",
        list,
        options.clone(),
        &[("PATH", Path::new(&path))],
    );
    let started = fs::read_to_string(&seen).unwrap_or(answer);
    assert_eq!(started, format!("{outside}/gh\n"));
    fs::remove_file(&seen).unwrap();

    let query = serde_json::json!(["forge.query_pull_requests", "0".repeat(40)]);
    // Where no program lies: `/usr/bin` may have a `gh`.
    let answer = ask_with(
        "forge.call",
        query,
        options,
        &[("PATH", inside.to_string().as_ref())],
    );
    let wanted = format!(
        "gh is not installed (not found on PATH) ({inside}/gh is not used: it lies in the repository, or its \
         PATH entry is not absolute)"
    );
    assert!(answer.contains(&wanted), "{answer}");
    assert!(!seen.exists());
}

/// A program that a message says to be missing is named when it lies in the repository.
#[test]
fn a_message_names_the_program_that_is_not_used() {
    let folder = Folder::new();
    let repo = repository(&folder, "repo", "subject");
    let kept = "{\"schema_version\": 1, \"workflow_version\": \"2.12.0\", \"profile\": \"full\", \"managed\": {}}";
    folder.write("repo/.workflow-manager/installation.json", kept);
    write_program(&repo.join("workflow-manager"), "#!/bin/sh\n");
    // Not absolute, so it is used by none.
    let path = Path::new(".:/usr/bin:/bin");
    let mut child = Command::new(SHIM);
    let child = child.current_dir(&repo).env("PATH", path);
    let mut child = child
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let request =
        serde_json::json!({"op": "managed.call", "args": ["inspect", repo, null], "kwargs": {}});
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(request.to_string().as_bytes()).unwrap();
    drop(stdin);
    let answer = String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap();
    assert!(
        answer.contains("workflow-manager is not used: it lies in the repository"),
        "{answer}"
    );
}

/// A program of a reviewer is looked up as every other one: a file that cannot be run is passed over.
#[test]
fn a_file_that_cannot_run_is_no_program() {
    let folder = Folder::new();
    let (one, two) = (folder.path().join("one"), folder.path().join("two"));
    fs::create_dir(&two).unwrap();
    folder.write("one/reviewer", "x");
    write_program(&two.join("reviewer"), "#!/bin/sh\n");
    let path = format!("{}:{}:/usr/bin:/bin", one.display(), two.display());
    let args = serde_json::json!([[["resolve_binary", "reviewer"]]]);
    let answer = ask("review.run", args, &[("PATH", Path::new(&path))]);
    let wanted = two.join("reviewer");
    assert!(answer.contains(wanted.to_str().unwrap()), "{answer}");
}

/// Each call reads the variables of the process anew, and `HOME` names the home folder only as an
/// absolute path.
#[test]
fn the_variables_are_read_at_the_call_and_only_an_absolute_home_counts() {
    const NAME: &str = "the_variables_are_read_at_the_call_and_only_an_absolute_home_counts";
    // It changes the variables of its process, so it has one of its own.
    if std::env::var_os("GIT_ENVIRONMENT_HOME").is_none() {
        let done = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", NAME])
            .env("GIT_ENVIRONMENT_HOME", "1")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&done.stdout);
        assert!(done.status.success() && said.contains("1 passed"), "{said}");
        return;
    }
    let folder = Folder::new();
    let home = repository(&folder, "home", "one");
    let home = home.canonicalize().unwrap();
    std::env::set_current_dir(&home).unwrap();
    for (value, is_home) in [
        (Some(home.as_os_str()), true),
        (Some("".as_ref()), false),
        (Some(".".as_ref()), false),
        (None, false),
    ] {
        match value {
            Some(value) => std::env::set_var("HOME", value),
            None => std::env::remove_var("HOME"),
        }
        assert_eq!(is_home_folder(&home), is_home, "{value:?}");
        // The home folder is no repository of the target.
        assert_eq!(
            repository_folders(&home).contains(&home),
            !is_home,
            "{value:?}"
        );
    }
    for value in ["first", "second"] {
        std::env::set_var("CALL", value);
        for env in [environ(), inherited_environ(), git_environ(Work::Read)] {
            let found = env.get(OsStr::new("CALL"));
            assert_eq!(
                found.map(|found| found.as_os_str()),
                Some(OsStr::new(value))
            );
        }
    }
}
