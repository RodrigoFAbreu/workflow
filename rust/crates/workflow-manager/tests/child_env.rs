//! Every program the Manager starts gets the environment of `child_env`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Each start, as (file, what its `.env(..)` is given), and why it is right. A start that is not
/// listed here fails the test.
const STARTS: [(&str, &str, &str); 5] = [
    (
        "compatibility.rs",
        "env",
        "`communicate`: its callers are listed below",
    ),
    (
        "retention.rs",
        "&env",
        "the Python that is looked up for a verified release's script, asked for its version and started",
    ),
    (
        "parity_install.rs",
        "",
        "the parity shim runs a case's own shell script",
    ),
    (
        "parity_retention_alert.rs",
        "",
        "the parity shim runs a case's own shell script",
    ),
    (
        "parity_source.rs",
        "",
        "the parity shim runs a case's own shell script",
    ),
];

fn sources(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|e| e == "rs") {
            found.push(path);
        }
    }
}

/// The source without its comment lines and its test module.
fn code(path: &Path) -> String {
    let text = fs::read_to_string(path).unwrap();
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect();
    let text = lines.join("\n");
    match text.find("#[cfg(test)]\nmod tests") {
        Some(at) => text[..at].to_owned(),
        None => text,
    }
}

/// The words and signs of `code`, each with where it starts. Literals and comments are left out.
fn tokens(code: &str) -> Vec<(usize, &str)> {
    let bytes = code.as_bytes();
    let word = |b: u8| b == b'_' || b.is_ascii_alphanumeric() || !b.is_ascii();
    let mut found = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let rest = &code[at..];
        let raw = rest.trim_start_matches(['b', 'c']).strip_prefix('r');
        let hashes = raw.map_or(0, |r| r.len() - r.trim_start_matches('#').len());
        let step = if rest.starts_with("//") {
            rest.find('\n').unwrap_or(rest.len())
        } else if rest.starts_with("/*") {
            rest.find("*/").map_or(rest.len(), |end| end + 2)
        } else if raw.is_some_and(|r| r[hashes..].starts_with('"')) {
            let open = rest.find('"').unwrap() + 1;
            let close = format!("\"{}", "#".repeat(hashes));
            rest[open..]
                .find(&close)
                .map_or(rest.len(), |end| open + end + close.len())
        } else if bytes[at] == b'"' {
            quoted(rest, '"')
        } else if bytes[at] == b'\''
            && (rest[1..].starts_with('\\') || rest[1..].chars().nth(1) == Some('\''))
        {
            quoted(rest, '\'')
        } else if word(bytes[at]) {
            let step = rest.bytes().position(|b| !word(b)).unwrap_or(rest.len());
            if !matches!(&rest[..step], "b" | "c") {
                found.push((at, &rest[..step]));
            }
            step
        } else if rest.starts_with("::") {
            found.push((at, "::"));
            2
        } else {
            if !bytes[at].is_ascii_whitespace() {
                found.push((at, &rest[..1]));
            }
            1
        };
        at += step;
    }
    found
}

/// The length of the literal that `text` starts with.
fn quoted(text: &str, quote: char) -> usize {
    let mut escaped = false;
    for (at, c) in text.char_indices().skip(1) {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            _ if c == quote => return at + 1,
            _ => {}
        }
    }
    text.len()
}

type Imports<'a> = BTreeMap<&'a str, Vec<&'a str>>;

/// The modules from which a glob import could bring in a way to start a program.
const NO_GLOB: [&str; 7] = [
    "std",
    "std::process",
    "workflow_platform",
    "workflow_platform::process",
    "workflow_core",
    "workflow_core::sys_access",
    "workflow_core::git",
];

/// Reads one tree of a `use` from `at`, adding what each local name stands for.
fn tree<'a>(
    words: &[(usize, &'a str)],
    mut at: usize,
    mut path: Vec<&'a str>,
    imports: &mut Imports<'a>,
    public: bool,
) -> Result<usize, String> {
    let word = |at: usize| words.get(at).map_or(";", |w| w.1);
    loop {
        match word(at) {
            "::" => at += 1,
            "{" => {
                at += 1;
                while word(at) != "}" && word(at) != ";" {
                    at = tree(words, at, path.clone(), imports, public)?;
                    if word(at) == "," {
                        at += 1;
                    }
                }
                return Ok(at + 1);
            }
            "*" => {
                let glob = resolve(imports, &path).join("::");
                if NO_GLOB.contains(&glob.as_str()) {
                    return Err(format!("a glob import of {glob} hides what starts"));
                }
                return Ok(at + 1);
            }
            segment => {
                if segment != "self" || path.is_empty() {
                    path.push(segment);
                }
                at += 1;
                if word(at) == "::" {
                    continue;
                }
                let full = resolve(imports, &path);
                let mut name = *path.last().unwrap();
                if word(at) == "as" {
                    name = word(at + 1);
                    at += 2;
                    let end = full.last().copied().unwrap_or_default();
                    if ["communicate", "launch_script", "run_phase", "run"].contains(&end) {
                        return Err(format!("{end} under another name"));
                    }
                }
                if public && full.iter().any(|s| *s == "Command" || *s == "process") {
                    return Err(format!("{} is handed on", full.join("::")));
                }
                if full.ends_with(&["run", "run"]) {
                    return Err("run::run is imported by its own name".to_owned());
                }
                if name != "_" && full != [name] {
                    imports.insert(name, full);
                }
                return Ok(at);
            }
        }
    }
}

/// `path` with its first name replaced by what an import says it stands for.
fn resolve<'a>(imports: &Imports<'a>, path: &[&'a str]) -> Vec<&'a str> {
    let mut path = path.to_vec();
    for _ in 0..imports.len() {
        let Some(full) = path.first().and_then(|first| imports.get(first)) else {
            break;
        };
        if full.first() == path.first() {
            break;
        }
        path.splice(..1, full.iter().copied());
    }
    path
}

/// Where each program is started in `code`, or what there hides a start.
fn starts(code: &str) -> Result<Vec<usize>, String> {
    let words = tokens(code);
    let word = |at: usize| words.get(at).map_or("", |w| w.1);
    let name = |w: &str| w.starts_with(|c: char| c == '_' || c.is_alphabetic());
    let mut imports = Imports::new();
    let mut used = vec![false; words.len()];
    let mut at = 0;
    while at < words.len() {
        if word(at) == "extern" && word(at + 1) == "crate" {
            return Err("extern crate".to_owned());
        }
        if word(at) == "use" {
            let public = at > 0 && (word(at - 1) == "pub" || word(at - 1) == ")");
            let end = tree(&words, at + 1, Vec::new(), &mut imports, public)?;
            used[at..end.min(words.len())].fill(true);
            at = end;
        } else {
            at += 1;
        }
    }
    let mut found = Vec::new();
    for at in 0..words.len() {
        if used[at] || !name(word(at)) || (at > 1 && word(at - 1) == "::" && name(word(at - 2))) {
            continue;
        }
        let mut path = vec![word(at)];
        let mut end = at + 1;
        while word(end) == "::" && name(word(end + 1)) {
            path.push(word(end + 1));
            end += 2;
        }
        let full = resolve(&imports, &path);
        let text = full.join("::");
        for hidden in [
            "workflow_core::sys_access::execute",
            "workflow_core::git",
            "workflow_core::programs::host_command",
        ] {
            if text == hidden || text.starts_with(&format!("{hidden}::")) {
                return Err(text);
            }
        }
        for command in [
            "std::process::Command",
            "workflow_platform::process::Command",
        ] {
            if text == format!("{command}::new") {
                found.push(words[at].0);
            }
            let before = |back: usize| at.checked_sub(back).map_or("", word);
            let other = before(1) == "<" || (before(1) == "=" && before(3) == "type");
            if text == command && other {
                return Err(format!("{command} under another name or in angle brackets"));
            }
        }
    }
    Ok(found)
}

/// What the `.env(..)` of the statement is given, or nothing.
fn environment(statement: &str) -> &str {
    let Some((_, rest)) = statement.split_once(".env(") else {
        return "";
    };
    let mut depth = 0;
    for (at, c) in rest.char_indices() {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => return &rest[..at],
            ')' => depth -= 1,
            _ => {}
        }
    }
    rest
}

#[test]
fn every_program_is_started_with_the_cleaned_environment() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&root, &mut files);
    files.sort();
    let mut found = Vec::new();
    for path in &files {
        let file = path.strip_prefix(&root).unwrap().display().to_string();
        if file.ends_with("_tests.rs") {
            continue;
        }
        let code = code(path);
        for other in ["posix_spawn", "libc::exec", "libc::fork", ".exec()"] {
            assert!(!code.contains(other), "{file}: {other}");
        }
        for at in starts(&code).unwrap_or_else(|hidden| panic!("{file}: {hidden}")) {
            let statement = code[at..].split(';').next().unwrap();
            found.push((file.clone(), environment(statement).to_owned()));
        }
    }
    found.sort();
    let mut listed: Vec<(String, String)> = STARTS
        .iter()
        .map(|(file, env, _)| (file.to_string(), env.to_string()))
        .collect();
    listed.sort();
    assert_eq!(found, listed, "(file, its environment) of each start");

    // `communicate` starts what it is given, so each of its callers is listed with where its
    // environment comes from.
    let mut callers = Vec::new();
    for path in &files {
        let file = path.strip_prefix(&root).unwrap().display().to_string();
        if file.ends_with("_tests.rs") {
            continue;
        }
        let code = code(path);
        for (at, _) in code.match_indices("communicate(") {
            let before = &code[..at];
            let longer = before.ends_with(|c: char| c == '_' || c.is_alphanumeric());
            if longer || before.ends_with("fn ") {
                continue;
            }
            let given = code[at..].split(';').next().unwrap();
            assert!(
                given.starts_with("communicate(repo, &argv, &env, ")
                    || given.starts_with("communicate(target, &argv, &env, "),
                "{file}: {given}"
            );
            let made = before.rfind("let env = ").map(|from| &before[from..]);
            let made = made
                .and_then(|text| text.split(';').next())
                .unwrap_or_default();
            callers.push((file.clone(), made.to_owned()));
        }
    }
    let expected = [
        ("compatibility.rs", "let env = git_env(repo, &[], false)"),
        (
            "retention_cleanup.rs",
            "let env = git_env(target, config, true)",
        ),
    ]
    .map(|(file, made)| (file.to_owned(), made.to_owned()));
    assert_eq!(callers, expected, "(file, its environment) of each caller");

    let facts = code(&root.join("compatibility.rs"));
    assert!(facts.contains("hermetic(child_env(target), extra_config, drop_config_parameters)"));
    // Where each program is looked up.
    assert!(facts.contains("Process::new(program(&argv[0], env, target))"));
    let retention = code(&root.join("retention.rs"));
    for part in [
        "let env = child_env(root);",
        "let command = |program: &Path| {\n        Command::new(program)",
        "folders: &target_folders(root),",
        "command(&python.path)",
    ] {
        assert!(retention.contains(part), "{part}");
    }

    // A release's script gets `child_env` of the root its caller names, so each caller is listed
    // with that root, and so are the callers of the phases that start the script.
    let mut named = Vec::new();
    for path in &files {
        let file = path.strip_prefix(&root).unwrap().display().to_string();
        if file.ends_with("_tests.rs") {
            continue;
        }
        let code = code(path);
        for call in ["launch_script(", "run::run(", "run_phase("] {
            for (at, _) in code.match_indices(call) {
                if code[..at].ends_with("fn ") {
                    continue;
                }
                let given = code[at + call.len()..].split(',').next().unwrap();
                named.push((file.clone(), call, given.trim().to_owned()));
            }
        }
    }
    named.sort();
    let mut expected = [
        ("cli/cleanup.rs", "run::run(", "target"),
        ("cli/unattended.rs", "run::run(", "target"),
        ("cli/unattended.rs", "run_phase(", "target"),
        ("parity_retention.rs", "launch_script(", "&root"),
        ("parity_retention_cleanup.rs", "run::run(", "&target"),
        ("parity_retention_prune.rs", "run_phase(", "&target"),
        ("retention.rs", "launch_script(", "&root"),
        ("retention_prune.rs", "launch_script(", "&self.root"),
        ("retention_run.rs", "launch_script(", "&self.root"),
    ]
    .map(|(file, call, given)| (file.to_owned(), call, given.to_owned()));
    expected.sort();
    assert_eq!(named, expected, "(file, call, the root or target it names)");

    // What those roots are: the repository's own folder.
    for (file, made) in [
        ("retention.rs", "let root = py_realpath(target)"),
        ("retention_run.rs", "let root = py_realpath(target)?;"),
        ("retention_prune.rs", "root: py_realpath(target)?,"),
    ] {
        assert!(code(&root.join(file)).contains(made), "{file}: {made}");
    }
}

#[test]
fn a_start_is_found_however_it_is_named() {
    for planted in [
        "use std::process::Command; fn f() { Command::new(\"git\"); }",
        "fn f() { std::process::Command::new(\"git\"); }",
        "fn f() { ::std::process::Command::new(\"git\"); }",
        "use std::{process::Command}; fn f() { Command::new(\"git\"); }",
        "use std::{fs, process::{Command, Stdio}}; fn f() { Command::new(\"git\"); }",
        "use std::process; fn f() { process::Command::new(\"git\"); }",
        "use std::process::{self, Stdio}; fn f() { process::Command::new(\"git\"); }",
        "use workflow_platform::process::{self, Interrupts}; fn f() { process::Command::new(\"git\"); }",
        "use std::process::Command as Other; fn f() { Other::new(\"git\"); }",
        "use std::process as other; fn f() { other::Command::new(\"git\"); }",
        "use std as other; fn f() { other::process::Command::new(\"git\"); }",
        "use workflow_platform as w; use w::process::Command; fn f() { Command::new(\"git\"); }",
        "use std::process::Command; fn f() { let start = Command::new; }",
    ] {
        assert_eq!(starts(planted).map(|found| found.len()), Ok(1), "{planted}");
    }
    for planted in [
        "use std::process::*;",
        "use workflow_platform::process::{*};",
        "pub use std::process::Command;",
        "use std::process::Command; type Other = Command;",
        "use std::process::Command; fn f() { <Command>::new(\"git\"); }",
        "extern crate std as other;",
        "use workflow_core::git::SystemGit;\nfn f() { SystemGit::locate(); }",
        "use workflow_core::sys_access; fn f() { sys_access::execute(a, b); }",
        "use workflow_core::programs::host_command; fn f() { host_command(\"git\", None); }",
        "use crate::compatibility::communicate as other;",
        "use crate::retention_run::run::run;",
    ] {
        assert!(starts(planted).is_err(), "{planted}");
    }
    for other in [
        "use other::Command; fn f() { Command::new(\"git\"); }",
        "fn f() { let text = \"std::process::Command::new\"; let quote = '\"'; }",
        "fn f() { let text = r#\"a \" std::process::Command::new\"#; }",
    ] {
        assert_eq!(starts(other), Ok(Vec::new()), "{other}");
    }
}
