//! Rules that the program's own source keeps, whatever a later change adds.
//!
//! Every file under `src/` is read, so a new one is held to the rules without a change here. A
//! rule has a list of allowed places with a reason for each; an unknown place fails, and so does
//! an entry that matches nothing any more. Each scan is also run over a planted source.
//!
//! What a scan cannot see: a command word that a function gets as an argument, a word that is
//! computed at run time, and what a program that was started writes itself. The rules therefore
//! also name every place that starts a program or names Git or `gh`. Texts with several words are
//! advice for a person or a script for a sandbox, and no command line of this program.

mod source_scan;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::Path;

use source_scan::{files, sources, Source, Token, Words};
use workflow_controller::gitrepo;
use workflow_core::git::{GitError, GitOutput};

/// Where a rule found something: the file, the function or constant, and what it is.
type Found = (String, String, String);

/// An allowed place, and why it is allowed.
type Allowed = (&'static str, &'static str, &'static str, &'static str);

/// Only for the parity cases: compiled into this library or into programs of their own, and never
/// installed. [`test_the_program_never_uses_the_parity_code`] keeps the program away from it.
const PARITY_ONLY: [&str; 2] = ["parity_ops/", "bin/workflow-controller-parity-"];

fn program() -> Vec<Source> {
    let mut sources = sources();
    sources.retain(|source| !PARITY_ONLY.iter().any(|part| source.file.starts_with(part)));
    sources
}

fn found(source: &Source, place: &str, what: impl Into<String>) -> Found {
    (source.file.clone(), place.to_owned(), what.into())
}

/// Compares what a rule found with its list, each entry as often as it stands there.
fn compare(rule: &str, mut found: Vec<Found>, lists: &[&[Allowed]]) {
    let mut problems = Vec::new();
    for (file, place, what, why) in lists.concat() {
        assert!(why.len() > 9, "{rule}: {file} {place} needs a reason");
        let entry = (file.to_owned(), place.to_owned(), what.to_owned());
        match found.iter().position(|one| *one == entry) {
            Some(at) => drop(found.remove(at)),
            None => problems.push(format!("allowed, but not there any more: {entry:?}")),
        }
    }
    problems.extend(found.iter().map(|one| format!("not allowed: {one:?}")));
    assert!(problems.is_empty(), "{rule}:\n{}", problems.join("\n"));
}

#[test]
fn test_a_list_of_allowed_places_holds_neither_more_nor_less() {
    const ONE: &[Allowed] = &[("a.rs", "f", "x", "a true reason")];
    const NO_REASON: &[Allowed] = &[("a.rs", "f", "x", "")];
    let x = || ("a.rs".to_owned(), "f".to_owned(), "x".to_owned());
    let refuses = |found: Vec<Found>, list: &'static [Allowed]| {
        std::panic::catch_unwind(|| compare("planted", found, &[list])).is_err()
    };
    assert!(!refuses(vec![x()], ONE));
    assert!(refuses(vec![], ONE), "an entry that matches nothing");
    assert!(
        refuses(vec![x(), x()], ONE),
        "a second one in the same place"
    );
    assert!(refuses(vec![x()], &[]), "an unknown place");
    assert!(refuses(vec![x()], NO_REASON), "no reason");
}

/// What a scan finds in one planted file, without the place.
fn planted(text: &str, scan: impl Fn(&Source) -> Vec<Found>) -> Vec<String> {
    let found = scan(&Source::new("planted.rs", text));
    found.into_iter().map(|(_, _, what)| what).collect()
}

#[test]
fn test_the_program_never_uses_the_parity_code() {
    let mut users = Vec::new();
    for source in program() {
        let names = |token: &&Token| token.name() == Some("parity_ops");
        users.extend(
            source
                .tokens
                .iter()
                .filter(names)
                .map(|_| source.file.clone()),
        );
    }
    assert_eq!(users, ["lib.rs"], "only the declaration of the module");
    let all: Vec<String> = sources().into_iter().map(|source| source.file).collect();
    for part in PARITY_ONLY {
        assert!(all.iter().any(|file| file.starts_with(part)), "{part}");
    }
}

/// A file that the scans do not read must be data, or have a rule of its own.
#[test]
fn test_every_file_that_is_no_rust_is_known() {
    let mut others = files();
    others.retain(|file| !file.ends_with(".rs"));
    let known = [
        "prices.json",
        "protocol_schema.json",
        "review_recorder_driver.py",
    ];
    assert_eq!(others, known);
    // The driver runs inside the target: it changes the state only through the Workflow's own
    // functions, and its one Git command only reads.
    let driver = include_str!("../src/review_recorder_driver.py");
    let starts: Vec<&str> = driver
        .lines()
        .map(str::trim)
        .filter(|line| {
            line.contains("git(") || line.contains("subprocess.") || line.contains("os.")
        })
        .collect();
    assert_eq!(
        starts,
        [
            "def git(root, *args):",
            "return subprocess.run([\"git\", *args], cwd=root, stdin=subprocess.DEVNULL, \
             capture_output=True, check=False)",
            "staged = git(root, \"diff\", \"--cached\", \"--name-only\", \"-z\")",
        ]
    );
    for word in [
        "open(",
        "write_text",
        "write_bytes",
        "unlink",
        "rename(",
        "eval(",
        "exec(",
    ] {
        assert!(!driver.contains(word), "{word}");
    }
}

// ------------------------------------------------------------- who starts programs

/// `Command::new`, an `exec` of this process, and the library's own runner of Git.
fn starts(source: &Source) -> Vec<Found> {
    let mut out = BTreeSet::new();
    for at in source.calls(&["new", "exec", "execute", "subprocess_run"]) {
        let name = source.tokens[at].name().unwrap();
        let what = match (name, source.path_before(at)) {
            ("new", Some("Command")) => "Command::new",
            ("new", _) => continue,
            ("execute", Some("sys_access")) => name,
            ("execute", None) if source.imports("sys_access").contains(&name) => name,
            ("execute", _) => continue,
            ("exec", _) if source.tokens[at - 1].is('.') && !source.inside(at + 1).is_empty() => {
                continue
            }
            _ => name,
        };
        out.insert(found(source, source.place(at), what));
    }
    for (at, pair) in source.tokens.windows(2).enumerate() {
        match pair {
            [name, next] if name.name() == Some("Command") && next.name() == Some("as") => {
                out.insert(found(
                    source,
                    source.place(at),
                    "Command under another name",
                ));
            }
            [name, next] if name.name() == Some("SystemGit") && next.is(':') => {
                out.insert(found(source, source.place(at), "SystemGit"));
            }
            // It holds a `SystemGit`.
            [name, next] if name.name() == Some("HostGit") && next.is(':') => {
                out.insert(found(source, source.place(at), "HostGit"));
            }
            _ => {}
        }
    }
    out.into_iter().collect()
}

const STARTS: &[Allowed] = &[
    (
        "codex_verify.rs",
        "probe",
        "exec",
        "its own method of that name, which runs the build under test through review/process.rs",
    ),
    (
        "evidence.rs",
        "commit_trailers",
        "HostGit",
        "reads the trailers of a commit as bytes",
    ),
    (
        "evidence.rs",
        "run_git",
        "HostGit",
        "reads the target's commits and state",
    ),
    (
        "forge.rs",
        "locations",
        "HostGit",
        "only asks for the temporary folders, to vet gh",
    ),
    (
        "gitrepo/subprocess.rs",
        "run",
        "SystemGit",
        "the runner behind HostGit",
    ),
    (
        "gitrepo/subprocess.rs",
        "unused_repository",
        "SystemGit",
        "asks whether a repository is where a command was refused, for the note about a variable",
    ),
    (
        "gitrepo/subprocess.rs",
        "spawn",
        "Command::new",
        "the runner behind gitrepo.rs, forge.rs, repo_policy.rs and the release commands",
    ),
    (
        "identity.rs",
        "run_git",
        "HostGit",
        "reads the Controller's own checkout",
    ),
    (
        "review/process.rs",
        "run",
        "Command::new",
        "the reviewers, testers and probes, each in its sandbox or its copy",
    ),
    (
        "runtime.rs",
        "git",
        "HostGit",
        "asks whether a folder is in a repository",
    ),
    (
        "runtime.rs",
        "git",
        "subprocess_run",
        "asks whether a folder is in a repository",
    ),
    (
        "self_copy/exec.rs",
        "become_program",
        "exec",
        "goes on as the checked copy; the only place where the running program changes",
    ),
    (
        "self_copy/exec.rs",
        "start",
        "Command::new",
        "the checked copy of this program",
    ),
    (
        "version.rs",
        "git",
        "HostGit",
        "reads the tags of the Controller's own checkout",
    ),
    (
        "version.rs",
        "run_git_bytes",
        "subprocess_run",
        "the same reader without the text mode, for the trailers of a commit",
    ),
    (
        "version.rs",
        "run_git_with",
        "subprocess_run",
        "the reader behind evidence.rs, identity.rs and version.rs",
    ),
    (
        "worker/launch.rs",
        "worker_command",
        "Command::new",
        "the worker of a job",
    ),
    (
        "worker/spawn.rs",
        "spawn_anchor",
        "Command::new",
        "the anchor, which is this program itself",
    ),
    (
        "workflow_contract.rs",
        "execute",
        "Command::new",
        "the Workflow's own scripts, and Git in folders of the Controller's own",
    ),
];

#[test]
fn test_every_place_that_starts_a_program_is_known() {
    compare(
        "starts a program",
        program().iter().flat_map(starts).collect(),
        &[STARTS],
    );
    let text = r#"
        use std::process::Command as Run;
        fn a() { std::process::Command::new("git").arg("push").status(); }
        fn b(mut command: Command) { command.exec(); }
        fn b2() { sys_access::execute(program, args); execute(context); }
        fn c() { subprocess_run(&SystemGit::default(), &call); } // Command::new("git")
        fn d() { subprocess_run(&HostGit::default(), &call); }
        #[cfg(test)] mod tests { fn d() { Command::new("true"); } }
    "#;
    let expected = [
        "Command under another name",
        "Command::new",
        "exec",
        "execute",
        "SystemGit",
        "subprocess_run",
        "HostGit",
        "subprocess_run",
    ];
    assert_eq!(planted(text, starts), expected);
}

// ------------------------------------------------------------ who names Git and gh

/// Every text that is exactly the name of the program, or a path to it.
fn program_names(source: &Source) -> Vec<Found> {
    let mut out = Vec::new();
    for (at, token) in source.tokens.iter().enumerate() {
        let name = token.text().map(|text| text.rsplit('/').next().unwrap());
        if let Some(name @ ("git" | "gh")) = name {
            out.push(found(source, source.place(at), name));
        }
    }
    out
}

const PROGRAM_NAMES: &[Allowed] = &[
    (
        "codex_carry/member.rs",
        "check_name",
        "git",
        "a name in a comparison or a record, no command",
    ),
    (
        "codex_carry/outward.rs",
        "check_git",
        "git",
        "a name in a comparison or a record, no command",
    ),
    (
        "codex_review_role/after_check.rs",
        "compare_files",
        "git",
        "a folder inside the scratch folder",
    ),
    (
        "codex_review_role/after_check.rs",
        "git",
        "git",
        "reads the clone of a review, with an index of its own",
    ),
    (
        "codex_sandbox/probe.rs",
        "PROBE_EXPECTED",
        "git",
        "the name of a probe",
    ),
    (
        "codex_sandbox/probe.rs",
        "probe_command",
        "git",
        "the name of a probe",
    ),
    (
        "codex_verify/host.rs",
        "git",
        "git",
        "makes the scratch repositories of a probe",
    ),
    (
        "codex_worker_sandbox/guard.rs",
        "guard_digest",
        "git",
        "a name in a comparison or a record, no command",
    ),
    (
        "codex_worker_sandbox/guard.rs",
        "check_guard",
        "git",
        "a name in a comparison or a record, no command",
    ),
    (
        "codex_worker_tree.rs",
        "make_clone",
        "git",
        "makes the private clone of a worker",
    ),
    (
        "codex_worker_tree.rs",
        "make_clone",
        "git",
        "sets up the private clone of a worker",
    ),
    (
        "forge.rs",
        "new",
        "gh",
        "the only place that names gh as a program",
    ),
    (
        "functional_review/git.rs",
        "git_argv",
        "git",
        "makes the clone and the scratch origin of a tester",
    ),
    (
        "functional_review/launchers.rs",
        "FAKE_PROGRAMS",
        "gh",
        "the name of a stand-in inside the tester's sandbox",
    ),
    (
        "functional_review/probe.rs",
        "PROBE_EXPECTED",
        "git",
        "the name of a probe",
    ),
    (
        "gitrepo.rs",
        "run_with",
        "git",
        "the only place that changes the target repository",
    ),
    (
        "gitrepo.rs",
        "parse_trailers",
        "git",
        "parses a text in an empty folder",
    ),
    (
        "identity.rs",
        "source_probe_failure",
        "git",
        "a name in the text of a refusal, no command",
    ),
    (
        "managed_repo.rs",
        "no_git_for",
        "git",
        "a name in the text of a refusal, no command",
    ),
    (
        "managed_repo.rs",
        "resolve_repository_root",
        "git",
        "asks for the root of the target",
    ),
    (
        "release_txn.rs",
        "range_notes",
        "git",
        "the text of a refusal",
    ),
    (
        "gitrepo/environment.rs",
        "script_environ",
        "git",
        "a program that a script of the Workflow starts by name",
    ),
    (
        "gitrepo/environment.rs",
        "script_environ",
        "gh",
        "a program that a script of the Workflow starts by name",
    ),
    (
        "gitrepo/subprocess.rs",
        "run",
        "git",
        "the program of HostGit, looked up outside the target",
    ),
    (
        "gitrepo/subprocess.rs",
        "unused_repository",
        "git",
        "looked up outside the repository that the note is about",
    ),
    (
        "gitrepo/subprocess.rs",
        "unused_repository",
        "git",
        "looked up outside the target: the two must be the same file",
    ),
    (
        "gitrepo/unseen.rs",
        "read",
        "git",
        "reads the clone of a worker, with the caller's runner",
    ),
    (
        "gitrepo/unseen.rs",
        "newly_ignored_paths",
        "git",
        "the name of a scratch folder",
    ),
    (
        "gitrepo/target.rs",
        "holds_every_git",
        "git",
        "looks whether a Git lies outside a target that is no repository; starts nothing",
    ),
    ("release_txn.rs", "range_notes", "git", "a key of a record"),
    (
        "release_txn.rs",
        "resumed_tag_notes",
        "git",
        "a key of a record",
    ),
    (
        "repo_policy.rs",
        "call_git",
        "git",
        "checks the format of a ref name",
    ),
    (
        "review/copy.rs",
        "build_copy",
        "git",
        "makes the private repository of a review copy",
    ),
    (
        "review/tester.rs",
        "local_origin_refs",
        "git",
        "reads the refs of a local origin",
    ),
    (
        "runtime.rs",
        "git",
        "git",
        "asks whether a folder is in a repository",
    ),
    (
        "version.rs",
        "call_of",
        "git",
        "reads commits, tags and the state",
    ),
    (
        "workflow_contract/git_isolation.rs",
        "completed",
        "git",
        "reads the target's settings before a query",
    ),
    (
        "workflow_contract/git_isolation.rs",
        "completed",
        "git",
        "a part of a refusal",
    ),
    (
        "workflow_contract/git_isolation.rs",
        "output",
        "git",
        "a part of a refusal",
    ),
    (
        "workflow_contract/git_isolation.rs",
        "output",
        "git",
        "a part of a refusal",
    ),
];

#[test]
fn test_every_place_that_names_git_or_gh_is_known() {
    let names = program().iter().flat_map(program_names).collect();
    compare("names Git or gh", names, &[PROGRAM_NAMES]);
    let text = r#"fn a() { run(["git", "x"]); once("/usr/bin/gh"); say("git push"); }"#;
    assert_eq!(planted(text, program_names), ["git", "gh"]);
}

/// What gives a call of Git its settings (`gitrepo/environment.rs`).
const SETTINGS: [&str; 5] = [
    "HostGit",
    "NO_REPLACE_OBJECTS",
    "git_environ",
    "private_git_environ",
    "script_environ",
];

/// The files that name Git only as a text, or in the arguments for a runner.
const NO_CALL_OF_GIT: &[&str] = &[
    "codex_carry/member.rs",
    "codex_carry/outward.rs",
    "codex_sandbox/probe.rs",
    "codex_worker_sandbox/guard.rs",
    "functional_review/probe.rs",
    "gitrepo/target.rs",
    "gitrepo/unseen.rs", // Its commands go to the runner of its caller.
    "release_txn.rs",
];

#[test]
fn test_every_file_that_starts_git_takes_the_settings_of_a_git_call() {
    let sources = program();
    let names = |source: &Source, wanted: &[&str]| {
        let mut words = source.tokens.iter().filter_map(Token::name);
        words.any(|word| wanted.contains(&word))
    };
    let without = sources.iter().filter(|source| {
        program_names(source)
            .iter()
            .any(|(_, _, name)| name == "git")
            && !names(source, &SETTINGS)
    });
    let without: Vec<_> = without.map(|source| source.file.as_str()).collect();
    assert_eq!(without, NO_CALL_OF_GIT);
    let direct = sources
        .iter()
        .filter(|source| names(source, &["SystemGit"]));
    let direct: Vec<_> = direct.map(|source| source.file.as_str()).collect();
    assert_eq!(direct, ["gitrepo/subprocess.rs"]);
}

// ---------------------------------------------------------- what Git and gh are told

/// The words of a command after the program and its general options.
fn command(words: &Words) -> Vec<&str> {
    let mut words = words.words.iter().map(|word| word.as_deref()).peekable();
    while let Some(word) = words.peek() {
        match word {
            Some("-c" | "-C") => drop(words.next()),
            None | Some("git" | "gh") => {}
            Some(option) if option.starts_with('-') => {}
            Some(_) => break,
        }
        words.next();
    }
    words.map(|word| word.unwrap_or("*")).collect()
}

/// Whether a Git or `gh` command with these words changes something, as far as they tell.
fn changes(command: &[&str]) -> bool {
    let has = |words: &[&str]| command.iter().any(|word| words.contains(word));
    let second = command.get(1).copied().unwrap_or("*");
    match command.first().copied().unwrap_or_default() {
        "add" | "am" | "apply" | "branch" | "checkout" | "checkout-index" | "cherry-pick"
        | "clean" | "clone" | "commit" | "commit-tree" | "fast-import" | "fetch"
        | "filter-branch" | "gc" | "init" | "maintenance" | "merge" | "mktag" | "mktree" | "mv"
        | "notes" | "pack-refs" | "prune" | "pull" | "push" | "read-tree" | "rebase"
        | "receive-pack" | "reflog" | "repack" | "replace" | "reset" | "restore" | "revert"
        | "rm" | "send-pack" | "sparse-checkout" | "stash" | "submodule" | "switch" | "tag"
        | "unpack-objects" | "update-index" | "update-ref" | "update-server-info"
        | "write-tree" => true,
        "config" => !has(&["--get", "--get-all", "--get-regexp", "--list", "-l"]),
        "remote" => second != "get-url",
        "worktree" => second != "list",
        "symbolic-ref" => {
            command[1..]
                .iter()
                .filter(|word| !word.starts_with('-'))
                .count()
                > 1
        }
        "hash-object" => has(&["-w"]),
        // The commands of `gh`.
        "pr" => !matches!(second, "list" | "view" | "checks" | "diff" | "status"),
        "release" => !matches!(second, "list" | "view" | "download"),
        "repo" => !matches!(second, "list" | "view"),
        "run" => !matches!(second, "list" | "view" | "watch"),
        "api" | "alias" | "auth" | "cache" | "extension" | "gist" | "gpg-key" | "issue"
        | "label" | "project" | "ruleset" | "secret" | "ssh-key" | "variable" | "workflow" => true,
        _ => false,
    }
}

/// Every command that changes something, whole; and in a function with one, every other list or
/// word with an option in it, because it may be added to that command.
fn commands(source: &Source) -> Vec<Found> {
    let words = source.words();
    let is_command = |words: &&Words| changes(&command(words));
    let places: BTreeSet<&str> = words
        .iter()
        .filter(is_command)
        .map(|w| w.place.as_str())
        .collect();
    let option = |word: &Option<String>| word.as_ref().is_some_and(|w| w.starts_with(['-', '+']));
    let more =
        |words: &&Words| places.contains(words.place.as_str()) && words.words.iter().any(option);
    let chosen = words
        .iter()
        .filter(|words| is_command(words) || more(words));
    chosen
        .map(|words| found(source, &words.place, words.shape()))
        .collect()
}

/// The commands that reach the user's repository, its remote or GitHub.
const COMMANDS: &[Allowed] = &[
    (
        "gitrepo.rs",
        "add_intent_to_add",
        "add -N --",
        "marks a new file as intended, so that a diff shows it; stores no content",
    ),
    (
        "gitrepo.rs",
        "remote_tag_message",
        "ls-remote -- * *",
        "reads the remote's tag before its fetch",
    ),
    (
        "gitrepo.rs",
        "remote_tag_message",
        "fetch --no-tags --no-write-fetch-head -- * *",
        "fetches a tag object by name into no ref",
    ),
    (
        "gitrepo.rs",
        "fetch",
        "fetch --no-tags --no-write-fetch-head -- *",
        "its refspecs passed check_fetch_refspec: tracking refs and new tags, never forced",
    ),
    (
        "gitrepo.rs",
        "create_and_switch",
        "switch -c *",
        "a new branch at HEAD, refused when it exists",
    ),
    (
        "gitrepo.rs",
        "switch_at_head",
        "switch --no-guess *",
        "a branch at HEAD's own commit, so no file changes",
    ),
    (
        "gitrepo.rs",
        "switch",
        "switch --no-guess *",
        "close-out, only from a clean tree",
    ),
    (
        "gitrepo.rs",
        "fast_forward",
        "merge --ff-only --no-edit *",
        "close-out, never anything but a fast-forward",
    ),
    (
        "gitrepo.rs",
        "landing_fetch",
        "fetch --no-tags --no-write-fetch-head --no-recurse-submodules --",
        "the clone's branch into the Controller's own landing ref",
    ),
    (
        "gitrepo.rs",
        "landing_merge",
        "merge --ff-only --no-overwrite-ignore --no-edit *",
        "the landing, never anything but a fast-forward",
    ),
    (
        "gitrepo.rs",
        "landing_delete_ref",
        "update-ref -d *",
        "the Controller's own landing ref, see the test below",
    ),
    (
        "gitrepo.rs",
        "push_branch",
        "push --porcelain -- * *",
        "a plain refspec, after the check that the remote is an ancestor",
    ),
    (
        "gitrepo.rs",
        "create_annotated_tag",
        "-c * -c *",
        "the identity of the tagger",
    ),
    (
        "gitrepo.rs",
        "create_annotated_tag",
        "tag -a --no-sign --cleanup=verbatim -m * -- * *",
        "a new tag, refused when it exists",
    ),
    (
        "gitrepo.rs",
        "push_tag",
        "push --porcelain -- * *",
        "a new tag, refused when the remote has it",
    ),
    (
        "gitrepo.rs",
        "merge_trunk",
        "merge --no-ff --no-edit *",
        "keeps the history; no step of the lifecycle calls it",
    ),
    (
        "gitrepo.rs",
        "merge_trunk",
        "diff --name-only --diff-filter=U -z",
        "reads the conflicts of that merge",
    ),
    (
        "gitrepo.rs",
        "merge_trunk",
        "rev-parse -q --verify MERGE_HEAD",
        "reads whether that merge is open",
    ),
    (
        "gitrepo.rs",
        "merge_trunk",
        "merge --abort",
        "ends that merge of its own on a conflict",
    ),
    (
        "forge.rs",
        "create_draft_pr",
        "pr create --draft --head * --base * --title * --body *",
        "always a draft",
    ),
    (
        "forge.rs",
        "mark_ready",
        "pr ready *",
        "after the acceptance",
    ),
    (
        "forge.rs",
        "edit_pr",
        "pr edit *",
        "the title and the body only",
    ),
    ("forge.rs", "edit_pr", "--title *", "an option of pr edit"),
    ("forge.rs", "edit_pr", "--body *", "an option of pr edit"),
    (
        "forge.rs",
        "merge_squash",
        "pr merge * --squash --match-head-commit * --subject * --body *",
        "the one merge, bound to the accepted head",
    ),
    (
        "forge.rs",
        "create_release",
        "release create *",
        "refused by gh without the tag on the remote",
    ),
    (
        "forge.rs",
        "create_release",
        "--verify-tag --title * --notes *",
        "options of release create",
    ),
    (
        "forge.rs",
        "upload_assets",
        "release upload *",
        "only to a draft, and never over a file",
    ),
    (
        "forge.rs",
        "publish_draft",
        "release edit * --draft=false",
        "publishes the draft",
    ),
];

/// The commands in repositories of the Controller's own.
const PRIVATE_COMMANDS: &[Allowed] = &[
    ("gitrepo.rs", "checkout_branch_at", "-c core.hooksPath=/dev/null -c gc.auto=0 -c maintenance.auto=false checkout -q -B * * --", "in the private clone of a worker, its only caller; see the test below"),
    ("gitrepo/unseen.rs", "changed_paths", "read-tree *", "fills an index in a scratch folder beside the clone of a worker"),
    ("gitrepo/unseen.rs", "changed_paths", "status --porcelain=v1 -z --untracked-files=no --no-renames", "reads with that index, which it may write"),
    ("codex_worker_tree.rs", "make_clone", "git clone --no-checkout --no-local --no-hardlinks --no-tags --single-branch --branch * -c core.hooksPath=/dev/null -c gc.auto=0 -c maintenance.auto=false --", "makes the private clone of a worker"),
    ("codex_worker_tree.rs", "make_clone", "git -C *", "starts a command in the private clone of a worker"),
    ("codex_worker_tree.rs", "make_clone", "remote remove origin", "in the private clone of a worker"),
    ("codex_worker_tree.rs", "make_clone", "config --local * *", "in the private clone of a worker"),
    ("codex_bridge.rs", "fill", "init -q --bare check.git", "a scratch repository in the sandbox's folder"),
    ("codex_review_role/after_check.rs", "compare_files", "read-tree *", "fills an index in a scratch folder, named by GIT_INDEX_FILE"),
    ("codex_review_role/after_check.rs", "compare_files", "ls-files -z --others", "reads with that index"),
    ("codex_review_role/after_check.rs", "compare_files", "ls-tree -r -l -z --full-tree *", "reads a commit of the clone"),
    ("codex_verify/host.rs", "make_clone", "init -q --template= -b main", "the scratch repository of a probe"),
    ("codex_verify/host.rs", "make_clone", "fast-import --quiet", "the scratch repository of a probe"),
    ("codex_verify/host.rs", "make_clone", "read-tree HEAD", "the scratch repository of a probe"),
    ("codex_verify/host.rs", "make_clone", "update-index --refresh", "the scratch repository of a probe"),
    ("codex_verify/host.rs", "make_origin", "init -q --bare --template=", "the scratch origin of a probe"),
    ("functional_review/sandbox.rs", "clone_candidate", "init -q --bare *", "the scratch origin of a tester"),
    ("functional_review/sandbox.rs", "clone_candidate", "clone -q --no-hardlinks --no-checkout -c", "makes the clone of a tester"),
    ("functional_review/sandbox.rs", "clone_candidate", "checkout -q -B * *", "in the clone of a tester"),
    ("functional_review/sandbox.rs", "clone_candidate", "remote remove origin", "in the clone of a tester"),
    ("functional_review/sandbox.rs", "clone_candidate", "remote add origin *", "the scratch origin, in the clone of a tester"),
    ("functional_review/sandbox.rs", "clone_candidate", "push -q -u origin *", "from the clone of a tester to its scratch origin"),
    ("functional_review/sandbox.rs", "fill_sandbox", "init -q --bare check.git", "a scratch repository in the sandbox's folder"),
    ("review/copy.rs", "PRIVATE_REPOSITORY", "init -q", "in the copy of a review"),
    ("review/copy.rs", "PRIVATE_REPOSITORY", "add -A -f", "in the copy of a review"),
    ("review/copy.rs", "PRIVATE_REPOSITORY", "-c user.name=review -c user.email=review@invalid -c commit.gpgsign=false -c core.hooksPath=/dev/null -c gc.auto=0 -c maintenance.auto=false commit -q --allow-empty -m review copy", "in the copy of a review"),
];

/// Lists and words that are no command.
const NO_COMMANDS: &[Allowed] = &[
    (
        "gitrepo.rs",
        "config_probe",
        "config",
        "reads: --get and the like come from its one caller, and quiet options from here",
    ),
    (
        "buildinfo.rs",
        "BUILD_ORIGIN_RELEASE",
        "release",
        "a value of the build information",
    ),
    (
        "cli/follow.rs",
        "follow_target",
        "run",
        "a kind of thing to follow",
    ),
    (
        "codex_review_role.rs",
        "name",
        "submodule",
        "the name of a refusal",
    ),
    (
        "codex_worker_landing.rs",
        "name",
        "submodule",
        "the name of a refusal",
    ),
    (
        "forge.rs",
        "pull_request_url",
        "* * * pull *",
        "the parts of a URL",
    ),
    (
        "functional_review/host_rerun.rs",
        "REMOVED",
        "clone origin.git home",
        "names of folders",
    ),
    (
        "functional_review/sandbox.rs",
        "fill_sandbox",
        "clone .git",
        "the parts of a path",
    ),
    (
        "identity.rs",
        "SOURCE_KIND_COMMIT",
        "commit",
        "a value of the pin",
    ),
    (
        "identity.rs",
        "SOURCE_KIND_WORKTREE",
        "worktree",
        "a value of the pin",
    ),
    (
        "milestone_branch/pull_request.rs",
        "pull_request_url",
        "* * * pull *",
        "the parts of a URL",
    ),
    (
        "observe/follower.rs",
        "name",
        "run",
        "a kind of thing to follow",
    ),
    (
        "protocol.rs",
        "run_evidence",
        "release operation cwd argv returncode stdout_tail stderr_tail",
        "keys of a record",
    ),
    (
        "repo_policy.rs",
        "MERGE_METHOD_MERGE",
        "merge",
        "a value of the policy",
    ),
    (
        "repo_policy.rs",
        "BUILD",
        "commit tag version",
        "placeholders of the policy",
    ),
    (
        "repo_policy.rs",
        "PUBLICATION",
        "commit tag version",
        "placeholders of the policy",
    ),
    (
        "repo_policy.rs",
        "PUBLICATION_NOTES",
        "commit release_notes tag version",
        "placeholders of the policy",
    ),
    (
        "repo_policy.rs",
        "parse_policy",
        "branch remote",
        "keys of the policy",
    ),
    (
        "review_rounds.rs",
        "SOURCE_WORKFLOW",
        "workflow",
        "where a count comes from",
    ),
    (
        "routing.rs",
        "SOURCE_CACHE",
        "cache",
        "where a list of models comes from",
    ),
    (
        "worker_stream.rs",
        "KNOWN_SYSTEM_SUBTYPES",
        "init background_tasks_changed task_started task_updated task_notification",
        "kinds of events",
    ),
];

#[test]
fn test_every_command_that_changes_something_is_known() {
    let commands = program().iter().flat_map(commands).collect();
    compare(
        "changes something",
        commands,
        &[COMMANDS, PRIVATE_COMMANDS, NO_COMMANDS],
    );
}

/// The words `sub` and `option` never stand in one command.
const NEVER_TOGETHER: &[(&str, &[&str])] = &[
    ("branch", &["-D", "-d", "-f", "-M"]),
    ("checkout", &["-B", "-f"]),
    ("commit", &["--amend"]),
    ("push", &["-d", "-f", "--delete"]),
    ("reset", &["--hard", "--keep", "--merge"]),
    ("switch", &["-C", "-f", "--discard-changes"]),
    ("tag", &["-d", "-f"]),
    ("update-ref", &["-d"]),
];

/// Options and commands that have no use here at all, wherever the word stands.
fn is_forbidden(word: &str) -> bool {
    let refspec = word.strip_prefix('+');
    word.starts_with("--force")
        || refspec.is_some_and(|rest| rest.contains(':') || rest.starts_with("refs/"))
        || [
            "--admin",
            "--amend",
            "--auto",
            "--clobber",
            "--delete",
            "--delete-branch",
            "--disable-auto",
            "--discard-changes",
            "--hard",
            "--mirror",
            "--prune",
            "cherry-pick",
            "filter-branch",
            "rebase",
            "reflog",
            "stash",
        ]
        .contains(&word)
}

/// What rewrites or deletes, or could merge something else than the accepted head.
fn rewrites(source: &Source) -> Vec<Found> {
    let mut out = Vec::new();
    for (at, token) in source.tokens.iter().enumerate() {
        if let Some(word) = token.text().filter(|word| is_forbidden(word)) {
            out.push(found(source, source.place(at), word));
        }
    }
    for words in source.words() {
        let has = |word: &str| words.words.iter().flatten().any(|one| one == word);
        for (sub, options) in NEVER_TOGETHER {
            if has(sub) && options.iter().any(|option| has(option)) {
                out.push(found(source, &words.place, words.shape()));
            }
        }
        if matches!(command(&words)[..], ["pr", "merge", ..])
            && !(has("--squash") && has("--match-head-commit"))
        {
            out.push(found(source, &words.place, words.shape()));
        }
    }
    // A word that is put together of parts would pass every other scan.
    for (place, text) in source.built() {
        let words: Vec<&str> = text.split_whitespace().collect();
        let known = |word: &&str| is_forbidden(word) || ["merge", "push", "reset"].contains(word);
        if words.len() < 4 && words.iter().any(known) {
            out.push(found(source, &place, format!("built: {text}")));
        }
    }
    out
}

const REWRITES: &[Allowed] = &[
    (
        "cli/parser.rs",
        "add_verify_commands",
        "--force",
        "an option of verify-claude-build, which probes again",
    ),
    (
        "cli/parser.rs",
        "add_verify_commands",
        "--force",
        "an option of verify-codex-build, which probes again",
    ),
    (
        "verify_command.rs",
        "record",
        "+00:00",
        "the offset of a time",
    ),
    (
        "gitrepo.rs",
        "landing_delete_ref",
        "update-ref -d *",
        "only the Controller's own landing ref",
    ),
    (
        "gitrepo.rs",
        "checkout_branch_at",
        "-c core.hooksPath=/dev/null -c gc.auto=0 -c maintenance.auto=false checkout -q -B * * --",
        "in the private clone of a worker",
    ),
    (
        "functional_review/sandbox.rs",
        "clone_candidate",
        "checkout -q -B * *",
        "in the clone of a tester",
    ),
];

#[test]
fn test_nothing_rewrites_or_deletes() {
    let rewrites = program().iter().flat_map(rewrites).collect();
    compare("rewrites or deletes", rewrites, &[REWRITES]);
}

#[test]
fn test_the_scans_catch_planted_commands() {
    let text = r##"
        //! Never run gh api, gh pr merge or git push --force from here.
        const VERB: &str = "merge";
        fn bad(root: &Path) {
            run(&["gh", "api", "repos/x/y"]);
            run(&["pr", "merge", "1", "--squash"]);
            run(&["pr", "close", "1"]);
            let mut argv = vec!["release", "upload", "v1"];
            argv.push("--clobber");
            run(&["release", "delete", "v1"]);
            git(root, &["push", "--force", "origin", "main"]);
            git(root, &["push", "origin", &format!("+{name}:{name}")]);
            git(root, &["-c", "a=b", "reset", "--hard", "HEAD"]);
            git(root, &["tag", "-a", "-f", "v1"]);
            git(root, &["update-ref", "-d", &name]);
            Command::new("git").arg("clean").arg("-fd");
            let word = if x { "rebase" } else { concat!("mer", "ge") };
            let word = "mer".to_owned() + "ge";
            let word = ["pu", "sh"].concat();
            let word = format!("{}ge", "mer");
        }
        fn fine() {
            run(&["pr", "view", "1"]);
            run(&["rev-parse", "HEAD"]);
            say("git push --force is never run", ("merge", 1), 'x', r#"git "reset" --hard"#);
        }
        #[cfg(test)]
        mod tests { fn a() { git(root, &["push", "--force"]); } }
    "##;
    let expected = [
        "merge",
        "gh api repos/x/y",
        "pr merge 1 --squash",
        "pr close 1",
        "release upload v1",
        "--clobber",
        "release delete v1",
        "push --force origin main",
        "push origin *",
        "-c a=b reset --hard HEAD",
        "tag -a -f v1",
        "update-ref -d *",
        "clean",
        "-fd",
        "rebase",
    ];
    assert_eq!(planted(text, commands), expected);
    let expected = [
        "--clobber",
        "--force",
        "+{name}:{name}",
        "--hard",
        "rebase",
        "pr merge 1 --squash",
        "-c a=b reset --hard HEAD",
        "tag -a -f v1",
        "update-ref -d *",
        "built: merge",
        "built: merge",
        "built: push",
        "built: merge",
    ];
    assert_eq!(planted(text, rewrites), expected);
}

/// The files that call a function of the program.
fn callers(name: &str) -> Vec<String> {
    let sources = program();
    let calls = sources
        .iter()
        .filter(|source| source.calls(&[name]).next().is_some());
    calls.map(|source| source.file.clone()).collect()
}

/// The functions whose commands are allowed only because of who calls them.
#[test]
fn test_the_functions_for_one_caller_have_no_other() {
    assert_eq!(callers("checkout_branch_at"), ["codex_worker_tree.rs"]);
    assert_eq!(
        callers("config_probe"),
        ["codex_worker_tree.rs", "gitrepo/view.rs"]
    );
    assert_eq!(callers("merge_trunk"), [""; 0]);
    assert_eq!(callers("merge_squash"), ["milestone_branch/merge.rs"]);
    assert_eq!(callers("landing_fetch"), ["codex_worker_landing/land.rs"]);
    assert_eq!(callers("landing_merge"), ["codex_worker_landing/land.rs"]);
}

/// The one deletion of a ref reaches the Controller's own names and nothing else.
#[test]
fn test_only_a_landing_ref_is_deleted() {
    let calls = RefCell::new(Vec::new());
    let runner = |argv: &[OsString]| -> Result<GitOutput, GitError> {
        let words = argv.iter().map(|word| word.to_str().unwrap().to_owned());
        calls.borrow_mut().push(words.collect::<Vec<_>>());
        Ok(GitOutput {
            status: 0,
            stdout: Vec::new(),
            stderr: Vec::new(),
        })
    };
    let delete = |id: &str| gitrepo::landing_delete_ref(Path::new("/none"), id, Some(&runner));
    for id in [
        "",
        "a/b",
        "../heads/main",
        "a b",
        "a\nb",
        "-d",
        "a..b",
        "x.lock",
        "refs/heads/main",
    ] {
        assert!(delete(id).is_err(), "{id:?}");
    }
    assert!(calls.borrow().is_empty());
    let id = "0123456789abcdef0123456789abcdef";
    assert!(delete(id).is_ok(), "{:?}", delete(id).err());
    let calls = calls.into_inner();
    let last = calls[0][calls[0].len() - 3..].join(" ");
    assert_eq!(last, format!("update-ref -d refs/controller/landing/{id}"));
}

// ------------------------------------------------------------------- where it writes

/// Functions of the libraries that write, by the module that a path or a `use` names.
const WRITERS: &[(&str, &[&str])] = &[
    (
        "fs",
        &[
            "write",
            "copy",
            "rename",
            "remove_file",
            "remove_dir",
            "remove_dir_all",
            "create_dir",
            "create_dir_all",
            "hard_link",
            "soft_link",
            "symlink",
            "set_permissions",
            "chown",
        ],
    ),
    (
        "os",
        &[
            "mkdir_parents_exist_ok",
            "mkdir_parents",
            "mkdir_plain",
            "unlink_missing_ok",
            "write_text",
            "write_bytes",
            "rmtree_ignore_errors",
        ],
    ),
    ("UnixListener", &["bind"]),
    ("temp", &["make_dir_in"]),
    ("state_io", &["link"]),
    ("File", &["create", "create_new"]),
];

/// What checks a path before a write: [`runtime::assert_contained`](workflow_controller::runtime)
/// and the two functions of `runtime.rs` that begin with it.
const GUARDS: [&str; 3] = [
    "assert_contained",
    "contained_target",
    "open_contained_nofollow",
];

/// The calls that write: the index of each, in the order of the source.
fn writes(source: &Source, unchecked: &BTreeSet<String>) -> Vec<usize> {
    let imported: Vec<(&str, Vec<&str>)> = WRITERS
        .iter()
        .map(|(module, names)| (*module, *names))
        .map(|(module, names)| {
            let mut taken = source.imports(module);
            taken.retain(|name| names.contains(name));
            (module, taken)
        })
        .collect();
    let from_runtime = source.imports("runtime");
    let in_runtime = source.file == "runtime.rs";
    let names_in = |place: &str, name: &str| {
        let own = |at: &usize| source.place(*at) == place;
        (0..source.tokens.len())
            .filter(own)
            .any(|at| source.tokens[at].name() == Some(name))
    };
    let writes = |at: usize| {
        let name = source.tokens[at].name().unwrap();
        let arguments = source.inside(at + 1);
        let is_true = matches!(arguments, [one] if one.name() == Some("true"));
        match source.path_before(at) {
            Some(module) => {
                let library = WRITERS
                    .iter()
                    .any(|(m, names)| *m == module && names.contains(&name));
                library || module == "runtime" && unchecked.contains(name)
            }
            None if at > 0 && source.tokens[at - 1].is('.') => match name {
                "set_permissions" | "set_len" | "set_times" | "make_dir" => true,
                "write" | "append" | "create" | "create_new" | "truncate" if is_true => true,
                "create" => names_in(source.place(at), "DirBuilder"),
                "write" | "append" | "create_new" => {
                    !arguments.is_empty()
                        && names_in(source.place(at), "OpenOptions")
                        && arguments
                            .iter()
                            .all(|one| one.name().is_some_and(|n| n != "false"))
                }
                // Flags for `open` that are not known to only read.
                "custom_flags" => {
                    let known = ["O_NOFOLLOW", "O_NONBLOCK", "O_DIRECTORY"];
                    arguments
                        .iter()
                        .any(|one| one.name().is_some_and(|n| !known.contains(&n)))
                }
                _ => false,
            },
            None => {
                imported.iter().any(|(_, names)| names.contains(&name))
                    || unchecked.contains(name) && (in_runtime || from_runtime.contains(&name))
            }
        }
    };
    let called = (0..source.tokens.len()).filter(|at| {
        let next = source.tokens.get(at + 1).is_some_and(|next| next.is('('));
        let defined = *at > 0 && source.tokens[at - 1].name() == Some("fn");
        next && !defined && source.tokens[*at].name().is_some()
    });
    called.filter(|at| writes(*at)).collect()
}

/// The functions with a write that no guard in the same function comes before, each with what it
/// calls.
fn unguarded(source: &Source, unchecked: &BTreeSet<String>) -> Vec<Found> {
    let guards: Vec<usize> = source.calls(&GUARDS).collect();
    let mut out: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for at in writes(source, unchecked) {
        let (place, name) = (source.place(at), source.tokens[at].name().unwrap());
        let is_guarded = guards
            .iter()
            .any(|guard| *guard < at && source.place(*guard) == place);
        if !is_guarded && name != place {
            out.entry(place).or_default().insert(name);
        }
    }
    let shown = |names: BTreeSet<&str>| names.into_iter().collect::<Vec<_>>().join(" ");
    out.into_iter()
        .map(|(place, names)| found(source, place, shown(names)))
        .collect()
}

/// The functions of `runtime.rs` that write without a check of their own, also through another one
/// of them. A call of one of these is a write of the caller.
fn unchecked_in(runtime: &Source) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    loop {
        let found = unguarded(runtime, &names);
        let next: BTreeSet<String> = found.into_iter().map(|(_, place, _)| place).collect();
        if next == names {
            return names;
        }
        names = next;
    }
}

const WRITES: &[Allowed] = &[
    ("claude_build/watch.rs", "open", "bind", "the socket of a probe, which its sandbox must not reach"),
    ("codex_verify/host.rs", "open", "bind", "the socket of a probe, which its sandbox must not reach"),
    ("codex_carry/outward.rs", "write_out", "write_carried_file", "the one write into the target: the files of the carry set, each checked against its recorded digest first"),
    ("review/credentials.rs", "copy_back_credentials", "replace_external_file", "the operator's credential file, refreshed by the run, only when it is still the one that was copied"),
    ("runtime.rs", "settings_lock", "mkdir_parents_exist_ok", "the folder of the settings file, which the user names; the lock beside it is checked"),
    ("settings.rs", "clean", "settings_lock", "the settings file, on the user's command"),
    ("settings.rs", "fill_locked", "settings_lock", "the settings file, on the user's command"),
    ("runtime.rs", "ensure_runtime_root", "mkdir_parents_exist_ok remove_file write_bytes", "makes the root itself and proves that it can be written"),
    ("cli/pinned.rs", "dispatch_pinned", "ensure_runtime_root", "the runtime root that was resolved"),
    ("cli/usage.rs", "usage", "ensure_runtime_root", "the runtime root that was resolved"),
    ("runtime.rs", "through_temporary", "create_new custom_flags unlink_missing_ok write", "a step of the writers of runtime.rs, which check the target"),
    ("runtime.rs", "replace", "rename", "a step of the writers of runtime.rs"),
    ("runtime.rs", "chmod", "set_permissions", "a step; each caller is in this list or checked"),
    ("runtime.rs", "fchmod", "set_permissions", "a step, on a file that was opened after a check"),
    ("runtime.rs", "replace_external_file", "chmod replace through_temporary", "for one operator file; its one caller is in this list"),
    ("runtime.rs", "write_carried_file", "chmod mkdir_plain replace through_temporary", "refuses `..` and every symlink below its root, one part of the path at a time"),
    ("runtime.rs", "copy_directory", "chmod copy_file create symlink", "a step of copy_tree, which checks the target"),
    ("runtime.rs", "copy_file", "create_new write", "a step of copy_tree, which checks the target"),
    ("runtime.rs", "clear", "chmod remove_dir remove_file", "a step of remove_tree, which checks the target"),
    ("self_copy.rs", "fill", "create create_new write", "a folder with a random name in the checked folder of the copies"),
    ("self_copy.rs", "write_new", "create_new write", "a new file in the checked folder of the copies"),
    ("self_copy.rs", "reuse", "remove_file rename", "the pin of a copy, in the checked folder of the copies"),
    ("claude_build/verify.rs", "prepare", "mkdir_parents_exist_ok", "the probe's folder below the runtime root"),
    ("claude_build/verify.rs", "missing_component", "mkdir_plain", "the probe's folder below the runtime root"),
    ("claude_build/verify.rs", "cleanup", "remove_dir", "the folder of all probes, only when it is empty"),
    ("codex_bridge.rs", "fill", "mkdir_parents_exist_ok", "the sandbox's folder, checked by its caller"),
    ("codex_carry/inward.rs", "fill", "write_carried_file", "the private clone of a worker"),
    ("codex_review_role/after_check.rs", "new", "create", "a scratch folder beside the clone of a review"),
    ("codex_review_role/after_check.rs", "remove", "remove_dir_all", "that scratch folder"),
    ("codex_review_role/after_check.rs", "drop", "remove_dir_all", "that scratch folder"),
    ("codex_review_role/inputs.rs", "copy_inputs", "chmod", "the copy that write_bytes has just made"),
    ("codex_sandbox/build.rs", "build", "mkdir_parents_exist_ok", "the sandbox's folder below the runtime root"),
    ("codex_verify/host.rs", "short_folder", "make_dir_in", "a temporary folder of its own, short enough for a socket"),
    ("functional_review/host_rerun.rs", "rerun", "mkdir_parents_exist_ok", "the rerun's folder, checked by its caller"),
    ("functional_review/launchers.rs", "write_launchers", "chmod", "the script that write_bytes has just made"),
    ("functional_review/sandbox.rs", "fill_sandbox", "mkdir_parents_exist_ok", "the sandbox's folder, checked by its caller"),
    ("gitrepo/unseen.rs", "lay_out", "create_dir_all write", "a scratch folder beside the clone of a job, made anew"),
    ("gitrepo/unseen.rs", "place", "create_dir_all", "in that folder, only below it"),
    ("gitrepo/unseen.rs", "stand_in", "create_dir_all write", "in that folder, only below it"),
    ("gitrepo/view.rs", "make", "create create_dir symlink write", "a new folder beside the clone of a job"),
    ("gitrepo/view.rs", "remove", "remove_dir_all", "that folder"),
    ("functional_review/sandbox.rs", "make_private_dir", "create mkdir_parents_exist_ok", "the sandbox's folder, checked by its callers"),
    ("functional_review/settings.rs", "make_writable_links", "mkdir_parents_exist_ok symlink", "links in the clone of a tester to folders of its sandbox"),
    ("functional_review/short_tmp.rs", "short_dir", "make_dir_in", "a temporary folder of its own, short enough for a socket"),
    ("review/claude.rs", "build_claude_home", "chmod mkdir_parents_exist_ok", "the job's private home, below the runtime root"),
    ("review/home.rs", "build_home", "mkdir_parents_exist_ok", "the job's private home, below the runtime root"),
    ("stand_in.rs", "log_call", "append create", "inside a sandbox: the log that the sandbox's script names"),
    ("usage_probe.rs", "probe", "mkdir_parents_exist_ok", "the job's folder below the runtime root"),
    ("worker/launch.rs", "worker_command", "append", "adds to the two log files that create_log_file made; it cannot make or cut one"),
    ("cli/notifications.rs", "new", "make_dir_in", "a temporary folder of its own"),
    ("cli/notifications.rs", "drop", "remove_dir_all", "a temporary folder of its own"),
    ("gitrepo.rs", "parse_trailers", "make_dir", "a temporary folder of its own"),
    ("gitrepo.rs", "drop", "remove_dir_all", "a temporary folder of its own"),
    ("release_txn.rs", "with_scratch", "make_dir", "a temporary folder of its own"),
    ("release_txn.rs", "remove_scratch", "remove_dir_all", "a temporary folder of its own"),
    ("release_txn.rs", "open_tree", "set_permissions", "a temporary folder of its own, before its removal"),
    ("release_txn.rs", "complete_draft", "mkdir_plain", "a temporary folder of its own"),
    ("release_txn.rs", "publish", "mkdir_plain", "a temporary folder of its own"),
    ("worker/spawn.rs", "take", "make_dir", "a temporary folder of its own"),
    ("worker/spawn.rs", "drop", "remove_dir remove_file", "a temporary folder of its own"),
    ("workflow_contract/private_dir.rs", "with", "make_dir", "a temporary folder of its own"),
    ("workflow_contract/private_dir.rs", "remove", "remove_dir_all", "a temporary folder of its own"),
    ("workflow_contract/private_dir.rs", "unlock", "set_permissions", "a temporary folder of its own, before its removal"),
    ("workflow_contract.rs", "prepare_interpreter", "create_dir symlink", "a temporary folder of its own"),
    ("workflow_contract/git_isolation.rs", "copy_index", "set_times", "the copy of the index that write_bytes has just made"),
    ("generator_run/checks.rs", "read_regular", "custom_flags", "only reads: the flags are O_NOFOLLOW and O_NONBLOCK, named in a variable"),
];

#[test]
fn test_every_write_is_checked_or_known() {
    let sources = program();
    let runtime = sources
        .iter()
        .find(|source| source.file == "runtime.rs")
        .unwrap();
    let unchecked = unchecked_in(runtime);
    let found = sources
        .iter()
        .flat_map(|source| unguarded(source, &unchecked))
        .collect();
    compare("writes", found, &[WRITES]);
}

#[test]
fn test_the_write_scan_catches_planted_writes() {
    let runtime = Source::new(
        "runtime.rs",
        r#"
        pub fn write_json(root: &Path) { let path = contained_target(root)?; replace(path); }
        pub fn careless(path: &Path) { replace(path); }
        fn replace(path: &Path) { std::fs::rename(path, path); }
        "#,
    );
    let unchecked = unchecked_in(&runtime);
    assert_eq!(unchecked, ["careless", "replace"].map(str::to_owned).into());
    let text = r#"
        use std::fs::{self, remove_file, OpenOptions};
        use crate::runtime::{self, careless, write_json};
        fn a() { fs::write("x", "y"); std::fs::File::create("x"); }
        fn b() { runtime::write_json(root); write_json(root); fs::read("x"); File::open("x"); }
        fn c() { runtime::careless(path); }
        fn d() { careless(path); }
        fn e() { runtime::assert_contained(root, path)?; fs::write(path, "y"); }
        fn f() { fs::write(path, "y"); runtime::assert_contained(root, path)?; }
        fn g() { remove_file("x"); options.read(true).custom_flags(O_NOFOLLOW).open("x"); }
        fn h() { OpenOptions::new().append(true).open("x"); file.set_len(0); }
        fn i(mode: bool) { OpenOptions::new().write(mode).create(false).open("x"); }
        fn j() { OpenOptions::new().read(true).custom_flags(O_TRUNC).open("x"); }
        fn k() { let inner = || { fs::remove_dir_all("x") }; inner(); }
        fn l() { runtime::assert_contained(root, path)?; fn m() { fs::write("x", "y"); } }
    "#;
    let expected = [
        "create write",
        "careless",
        "careless",
        "write",
        "remove_file",
        "append set_len",
        "write",
        "custom_flags",
        "remove_dir_all",
        "write",
    ];
    assert_eq!(
        planted(text, |source| unguarded(source, &unchecked)),
        expected
    );
}

/// The writers without a check of their own have the callers that their reasons name.
#[test]
fn test_the_writers_for_one_purpose_have_no_other_caller() {
    let carried = ["codex_carry/inward.rs", "codex_carry/outward.rs"];
    assert_eq!(callers("write_carried_file"), carried);
    assert_eq!(callers("replace_external_file"), ["review/credentials.rs"]);
}

/// A name taken from a library under another one would pass the scans by name.
#[test]
fn test_no_writer_is_taken_under_another_name() {
    let renames = |source: &Source| -> Vec<Found> {
        let writers: Vec<&str> = WRITERS
            .iter()
            .flat_map(|(_, names)| names.iter().copied())
            .collect();
        let mut out = Vec::new();
        for three in source.tokens.windows(3) {
            let [Some(name), Some("as"), Some(other)] =
                [&three[0], &three[1], &three[2]].map(Token::name)
            else {
                continue;
            };
            if writers.contains(&name) || ["fs", "runtime", "File", "OpenOptions"].contains(&name) {
                out.push(found(source, "", format!("{name} as {other}")));
            }
        }
        out
    };
    compare(
        "renames a writer",
        program().iter().flat_map(renames).collect(),
        &[],
    );
    let text = "use std::fs::{write as put, read as get}; use std::fs as disk;";
    assert_eq!(planted(text, renames), ["write as put", "fs as disk"]);
}

/// What the program takes from the Workflow's library: helpers, and nothing that changes a target's
/// lifecycle. Only the Workflow's own scripts do that.
const LIBRARY: &[(&str, &str)] = &[
    ("clock", "the time"),
    ("entropy", "random names"),
    ("errors", "the error type"),
    ("fingerprint_worktree", "the digest of a link"),
    ("forge", "where temporary folders are"),
    (
        "git",
        "the runner of Git and its results; its uses are in STARTS",
    ),
    ("git_environment", "which variables reach Git"),
    ("programs", "where a program of the host is looked up"),
    ("pure_state", "the digest of a blob"),
    ("pyargparse", "the command line"),
    (
        "pyfmt",
        "Python's texts and paths; its writers are in WRITERS",
    ),
    ("pyjson", "the JSON reader"),
    ("state_io", "only `link`, which is in WRITERS"),
    ("state_reader", "the text of a path"),
    ("sys_access", "system calls"),
    ("temp", "temporary folders; its writers are in WRITERS"),
    ("wferr", "the error type"),
];

#[test]
fn test_only_helpers_come_from_the_workflows_library() {
    let modules = |source: &Source| -> Vec<String> {
        let mut out = Vec::new();
        for (at, token) in source.tokens.iter().enumerate() {
            let is_path = source.tokens.get(at + 1).is_some_and(|next| next.is(':'));
            if token.name() != Some("workflow_core") || !is_path {
                continue;
            }
            if !source.tokens[at + 3].is('{') {
                out.extend(source.tokens[at + 3].name().map(str::to_owned));
                continue;
            }
            for part in source.parts(at + 3) {
                out.extend(source.tokens[part.start].name().map(str::to_owned));
            }
        }
        out
    };
    let used: BTreeSet<String> = program().iter().flat_map(modules).collect();
    let known = LIBRARY.iter().map(|(name, _)| (*name).to_owned()).collect();
    assert_eq!(used, known);
    let from_state_io: BTreeSet<String> = program()
        .iter()
        .flat_map(|source| {
            let at = source.tokens.iter().enumerate();
            let at = at.filter(|(_, token)| token.name() == Some("state_io"));
            let names = at.map(|(at, _)| source.tokens[at + 3].name().unwrap_or("{").to_owned());
            names.collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(from_state_io, BTreeSet::from(["link".to_owned()]));
    let source = Source::new(
        "planted.rs",
        "use workflow_core::{git::X, step::Y}; use workflow_core::a::b;",
    );
    assert_eq!(modules(&source), ["git", "step", "a"]);
}

// ----------------------------------------------- the smaller rules of the program

/// `test_protocol_decision.py::StaticTest`: the decision for a protocol target takes what the
/// Workflow answers. It names no file of the lifecycle, reads no file, and asks one fact.
fn lifecycle_reads(source: &Source) -> Vec<Found> {
    let names = [
        ".ai-review",
        "REVIEW_FEEDBACK",
        "FUNCTIONAL_REVIEW",
        "MANIFEST",
        "LEDGER",
        "interpret-trailers",
        "Workflow-Checkpoint",
        "feedback_dir",
        "bundle_dir",
    ];
    let mut out = Vec::new();
    for (at, token) in source.tokens.iter().enumerate() {
        let is_call = source.tokens.get(at + 1).is_some_and(|next| next.is('('));
        if token
            .text()
            .is_some_and(|text| names.iter().any(|name| text.contains(name)))
        {
            out.push(found(source, source.place(at), token.text().unwrap()));
        }
        let Some(name) = token.name() else { continue };
        let reads = ["fs", "File", "OpenOptions", "WalkDir"].contains(&name)
            || is_call
                && (name.starts_with("read")
                    || name.starts_with("scandir")
                    || [
                        "open",
                        "exists",
                        "py_exists",
                        "is_file",
                        "py_is_file",
                        "is_dir",
                        "py_is_dir",
                        "metadata",
                        "glob",
                    ]
                    .contains(&name));
        if reads || is_call && source.path_before(at) == Some("evidence") {
            out.push(found(source, source.place(at), name));
        }
    }
    out
}

#[test]
fn test_the_protocol_decision_reads_no_file_of_the_lifecycle() {
    let sources = program();
    let mut own = sources.iter().filter(|source| {
        source.file == "protocol_decision.rs" || source.file.starts_with("protocol_decision/")
    });
    let source = own.next().unwrap();
    assert!(
        own.next().is_none(),
        "a second file of the module needs this rule too"
    );
    let allowed: &[Allowed] = &[(
        "protocol_decision.rs",
        "committed_state_gate",
        "uncommitted_implementation_state",
        "the one fact: whether HEAD holds the state that the working tree shows",
    )];
    compare("reads the lifecycle", lifecycle_reads(source), &[allowed]);
    // Besides the types that it works on, it uses what Python's module imports.
    let crates: BTreeSet<&str> = source
        .tokens
        .windows(4)
        .filter(|four| four[0].name() == Some("crate") && four[1].is(':'))
        .filter_map(|four| four[3].name())
        .collect();
    let expected = [
        "decision",
        "errors",
        "evidence",
        "functional_review",
        "managed_repo",
        "protocol",
        "runtime",
        "target_state",
        "value",
        "workflow_contract",
    ];
    assert_eq!(crates, expected.into());
    let text = r#"fn a() { let x = "a/MANIFEST.md"; std::fs::read_to_string(x); path.exists();
        evidence::read_feedback(x); evidence::STATE; } // LEDGER"#;
    let expected = [
        "a/MANIFEST.md",
        "fs",
        "read_to_string",
        "exists",
        "read_feedback",
    ];
    assert_eq!(planted(text, lifecycle_reads), expected);
}

/// `test_package_structure.py::RaisedByInvariantTest`: every refusal of a source or a copy says
/// which step raised it. `errors.rs` declares the class and is not looked at.
fn without_raised_by(source: &Source) -> Vec<Found> {
    let names_it = |tokens: &[Token]| tokens.iter().any(|token| token.text() == Some("raised_by"));
    let own = |place: &str| {
        let at = (0..source.tokens.len()).filter(|at| source.place(*at) == place);
        at.map(|at| source.tokens[at].clone()).collect::<Vec<_>>()
    };
    let mut out = Vec::new();
    for (at, token) in source.tokens.iter().enumerate() {
        let place = source.place(at);
        if token.name() == Some("SourceSnapshotError")
            && source.file != "errors.rs"
            && place != "snapshot_error"
            && !names_it(&own(place))
        {
            out.push(found(source, place, "SourceSnapshotError"));
        }
    }
    for at in source.calls(&["snapshot_error"]) {
        // The evidence stands in the call, or in the variable that the call names.
        let last = source.parts(at + 1).pop().map(|part| &source.tokens[part]);
        let variable = match last {
            Some([one]) => one.name(),
            _ => None,
        };
        let bound = (0..at).rev().find(|i| {
            source.tokens[*i].name() == Some("let")
                && variable.is_some()
                && source.tokens[i + 1..i + 3]
                    .iter()
                    .any(|token| token.name() == variable)
        });
        let bound = bound.filter(|i| source.place(*i) == source.place(at));
        let is_named =
            names_it(source.inside(at + 1)) || bound.is_some_and(|i| names_it(source.rest(i)));
        if !is_named {
            out.push(found(source, source.place(at), "snapshot_error"));
        }
    }
    out
}

#[test]
fn test_every_refusal_of_a_source_says_who_raised_it() {
    let sources = program();
    let missing = sources.iter().flat_map(without_raised_by).collect();
    compare("has no raised_by", missing, &[]);
    let calls = sources
        .iter()
        .map(|source| source.calls(&["snapshot_error"]).count());
    assert!(calls.sum::<usize>() > 9, "the scan finds the refusals");
    let text = r#"
        fn a() { snapshot_error(m, vec![("raised_by", text("pin"))]) }
        fn b() { let items = vec![("raised_by", text("pin"))]; snapshot_error(m, items) }
        fn c() { snapshot_error(m, vec![("path", text("raised_by it"))]) }
        fn d() { let items = vec![("path", text("x"))]; snapshot_error(m, items) }
        fn e() { ControllerError::new(ErrorKind::SourceSnapshotError, m) }
        fn f() { ControllerError::new(ErrorKind::DirtyControllerSourceError, m) }
    "#;
    let found = without_raised_by(&Source::new("planted.rs", text)).into_iter();
    assert_eq!(
        found.map(|(_, place, _)| place).collect::<Vec<_>>(),
        ["e", "c", "d"]
    );
}

/// `test_package_structure.py::NoHotReloadOrUserOverrideTest`: no escape hatch of the user. That the
/// running program changes only in `self_copy/exec.rs` is in [`STARTS`].
#[test]
fn test_there_is_no_user_override() {
    let names_it = |source: &Source| {
        let texts = source
            .tokens
            .iter()
            .filter_map(|token| token.text().or(token.name()));
        texts
            .filter(|text| text.to_uppercase().contains("USER_OVERRIDE"))
            .count()
    };
    assert_eq!(program().iter().map(names_it).sum::<usize>(), 0);
    let planted = Source::new(
        "planted.rs",
        r#"const USER_OVERRIDE: &str = "user_override=1";"#,
    );
    assert_eq!(names_it(&planted), 2);
}

/// `test_version_authority.py::SingleAuthorityTest`: the version of this program comes from the
/// variables that its build sets, and from nowhere in its source.
fn versions(source: &Source) -> Vec<Found> {
    let is_version = |text: &str| {
        let parts: Vec<&str> = text.split('.').collect();
        parts.len() == 3 && parts.iter().all(|part| part.parse::<u64>().is_ok())
    };
    let mut out = Vec::new();
    for (at, token) in source.tokens.iter().enumerate() {
        let is_macro = at > 1 && source.tokens[at - 1].is('(') && source.tokens[at - 2].is('!');
        let reads = is_macro
            .then(|| source.tokens[at - 3].name())
            .flatten()
            .is_some_and(|name| ["env", "option_env"].contains(&name));
        if token.text().is_some_and(|text| reads || is_version(text)) {
            out.push(found(source, source.place(at), token.text().unwrap()));
        }
    }
    out
}

const VERSIONS: &[Allowed] = &[
    (
        "binary_info.rs",
        "THIS_BUILD",
        "WORKFLOW_CONTROLLER_VERSION",
        "set by the build",
    ),
    (
        "binary_info.rs",
        "THIS_BUILD",
        "WORKFLOW_CONTROLLER_COMMIT",
        "set by the build",
    ),
    (
        "binary_info.rs",
        "THIS_BUILD",
        "WORKFLOW_CONTROLLER_DIRTY",
        "set by the build",
    ),
    (
        "binary_info.rs",
        "THIS_BUILD",
        "WORKFLOW_CONTROLLER_RELEASE_TAG",
        "set by the build",
    ),
    ("binary_info.rs", "check", "0.0.0", "stands for no version"),
    (
        "release_txn.rs",
        "classify_once",
        "0.0.0",
        "stands for no version",
    ),
    (
        "version.rs",
        "NO_TAG_VERSION",
        "0.0.0",
        "stands for no version",
    ),
    (
        "checkpoint_claims.rs",
        "LIFECYCLE_MIN_RELEASE",
        "2.6.0",
        "a release of the Workflow",
    ),
    (
        "functional_review/probe.rs",
        "VERIFIED_NATIVE_BUILDS",
        "2.1.303",
        "a release of Claude Code",
    ),
    (
        "managed_repo.rs",
        "VALIDATED_WORKFLOW_RELEASES",
        "2.5.1",
        "a release of the Workflow",
    ),
    (
        "managed_repo.rs",
        "VALIDATED_WORKFLOW_RELEASES",
        "2.6.0",
        "a release of the Workflow",
    ),
    (
        "managed_repo.rs",
        "REFERENCE_WORKFLOW_RELEASE",
        "2.5.1",
        "a release of the Workflow",
    ),
    (
        "workflow_contract.rs",
        "DROPPED_RELEASES",
        "2.5.1",
        "a release of the Workflow",
    ),
    (
        "workflow_contract.rs",
        "DROPPED_RELEASES",
        "2.6.0",
        "a release of the Workflow",
    ),
    (
        "repo_policy.rs",
        "SAMPLE_VERSIONS",
        "0.0.0",
        "a sample to try a template with",
    ),
    (
        "repo_policy.rs",
        "SAMPLE_VERSIONS",
        "1.2.3",
        "a sample to try a template with",
    ),
    (
        "repo_policy.rs",
        "SAMPLE_VERSIONS",
        "10.20.30",
        "a sample to try a template with",
    ),
];

#[test]
fn test_the_version_has_one_source() {
    compare(
        "names a version",
        program().iter().flat_map(versions).collect(),
        &[VERSIONS],
    );
    let text =
        r#"const VERSION: &str = "1.35.1"; fn a() { env!("CARGO_PKG_VERSION"); say("1.2"); }"#;
    assert_eq!(planted(text, versions), ["1.35.1", "CARGO_PKG_VERSION"]);
    // One reader of a version decides for every module what a version is.
    let defines = |source: &Source| {
        let pairs = source.tokens.windows(2);
        let is_one =
            |pair: &&[Token]| pair[0].name() == Some("fn") && pair[1].name() == Some("is_semver");
        vec![source.file.clone(); pairs.filter(is_one).count()]
    };
    let defined: Vec<String> = program().iter().flat_map(defines).collect();
    assert_eq!(defined, ["version.rs"]);
}
