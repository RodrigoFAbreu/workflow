//! `TestGlobalLockOrderItem372h` of `workflow_state_test.py`: the global lock order (item 372(h) of
//! `WORKFLOW_V2_PLAN.md`), over every place where the `workflow` product takes a lock, in the
//! crates of [`CRATES`]. The other products have locks of their own, which are no part of this order.
//!
//! The Python test reads `workflow_state.py` with two scripts, and this one reads the Rust sources
//! the same way, with a small tokenizer. Test code is left out, and so are the `*_ops` files (the
//! drivers of the parity shim, which take locks to set a case up).
//!
//! - Completeness: every call that can take a lock is in a function [`SITES`] lists, so a new lock
//!   fails here until someone gives it a place in the order, or a reason why it has none.
//! - Graph: for each stretch of code that runs while a primitive is held, every primitive reachable
//!   from it by calls is an edge. The edges must be exactly [`CODE_DERIVABLE`], a part of the
//!   sixteen edges of the plan's own table, whose blocking part has no cycle.
//! - Crates: [`CRATES`] are all the local crates `workflow` is built from, by `Cargo.lock`.
//! - Single attempt: a publication by `link` does not block only while nothing retries it.
//! - The checks can fail: sources changed in memory give the failure they must.
//!
//! What it cannot see: a lock taken through a trait object or a function pointer whose name does
//! not occur in the held stretch. Where a name is ambiguous it counts every function of that name.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

// ---------------------------------------------------------------------------------------------
// The declarations.
// ---------------------------------------------------------------------------------------------

/// What a function that contains a lock call is for.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Site {
    /// It takes this primitive; its body must mention this name of the path it locks.
    Takes(&'static str, &'static str),
    /// Its caller names the primitive; every caller must be a `Takes`.
    Shared,
    /// It takes no lock of the order, for this reason.
    Outside(&'static str),
}
use Site::{Outside, Shared, Takes};

/// The retention archive directory's lock: no primitive of the order, and never held together
/// with one.
const RETENTION: &str = "R";

/// By file (its module name) and function.
#[rustfmt::skip]
const SITES: &[(&str, &str, Site)] = &[
    ("plan_guard", "publish_plan_approval_guard", Takes("1", "plan_approval_guard_path")),
    ("state_io", "acquire_state_lock", Takes("2", "state_lock_path")),
    ("claims_io", "identity_document_lock", Takes("3", "lock_path")),
    ("git_transitions_5c_claims", "identity_lock", Takes("3", "WORKTREE_IDENTITY_LOCK_PATH")),
    ("git_transitions_5c_claims", "identity_gap_lock", Takes("4", "identity_gap_lock_path")),
    ("git_transitions_5b", "publish_guard", Takes("5", "guard_path")),
    ("git_transitions_5c_claims", "guard_mutation_lock", Takes("6", "guard_mutation_lock_path")),
    ("plan_guard", "plan_approval_guard_lock", Takes("7", "path")),
    ("git_transitions_5d", "claim_or_refuse", Takes("8", "claim_path")),
    ("git_transitions_5c_claims", "lifecycle_lock", Takes("9", "lifecycle_lock_path")),
    ("apply", "lock", Takes(RETENTION, "dir")),
    ("git_transitions_5c_claims", "with_flock", Shared),
    ("claims_io", "publish_claim_exclusive", Shared),
    ("protocol_verify", "load_under_shared_lock", Takes("2", "lock_path")),
    ("state_io", "flock_blocking", Outside("the flock wrapper; its callers are the sites")),
    ("state_io", "flock_nonblocking", Outside("the flock wrapper; its callers are the sites")),
    ("state_io", "link", Outside("the link wrapper; its callers are the sites")),
    ("sys_access", "link_follow", Outside("the system call behind the link wrapper")),
    // `fcntl` with a command that locks nothing
    ("sys_access", "replace_inherited", Outside("asks for the flags of a descriptor")),
    ("sys_access", "close_on_exec", Outside("sets the flags of a descriptor")),
    ("sys_access", "descriptor_flags", Outside("asks for the flags of a descriptor")),
    ("sys_access", "keep_over_exec", Outside("sets the flags of a descriptor")),
    ("sys_access", "duplicate_for_exec", Outside("duplicates a descriptor")),
    ("sys_access", "pipe_fill", Outside("asks for the size of a pipe")),
    ("state_io", "new", Outside("the registry of held primitives, not a lock")),
    // locks that never wait and that no other lock is taken under
    ("plan_guard", "lock_guard_inode", Outside("the holder's lock of an inode no other process can name yet")),
    ("plan_guard", "guard_held_by_another_process", Outside("a probe of the holder's lock, let go at once")),
    // names published once, that nothing takes or gives back as a lock (the plan's exclusions)
    ("claims_io", "publish_identity_gap_authorization_exclusive", Outside("a one-use authorization")),
    ("git_transitions_5g2", "open_plan_approval_journal", Outside("the plan-approval journal")),
    ("git_transitions_5h", "take_over_plan_approval_transaction", Outside("the claim on a dead journal epoch")),
    ("archive", "apply", Outside("the archive's temporary and final names, under the retention lock")),
    ("archive", "open_index", Outside("the archive's index, under the retention lock")),
    ("tarfile", "makelink", Outside("a hard link of an extracted archive")),
    ("temp", "create_file", Outside("a new temporary file")),
    // a `Mutex` of this process, held for one expression
    ("git", "calls", Outside("a Mutex")),
    ("git", "push", Outside("a Mutex")),
    ("git", "run", Outside("a Mutex")),
    ("ids", "next_hex", Outside("a Mutex")),
    ("linecache", "getlines", Outside("a Mutex")),
    ("linecache", "show", Outside("a Mutex and the error stream")),
    ("git_environment", "asked", Outside("a Mutex")),
    ("git_environment", "failed_in", Outside("a Mutex")),
    ("git_environment", "unused_repository", Outside("a Mutex")),
    ("programs", "remembered", Outside("a Mutex")),
    ("rmtree", "left_note", Outside("a Mutex")),
    ("rmtree", "rmtree_ignore_errors", Outside("a Mutex")),
    ("state_io", "registry", Outside("a Mutex")),
    ("temp", "next_name", Outside("a Mutex")),
];

/// The takers that are not in the registry of held primitives: a claim (8) outlives the process,
/// the shared lock is a reader's, and the retention lock is no primitive.
const UNRECORDED: &[&str] = &["claim_or_refuse", "load_under_shared_lock", "lock"];

/// The edges the sources prove, as `CODE_DERIVABLE` of `verify_372h_raw_edge_derivation.py`.
const CODE_DERIVABLE: &[(&str, &str)] = &[
    ("2", "8"),
    ("5", "2"),
    ("5", "3"),
    ("6", "5"),
    ("6", "8"),
    ("7", "1"),
    ("8", "5"),
    ("8", "6"),
    ("9", "2"),
    ("9", "3"),
    ("9", "5"),
    ("9", "6"),
    ("9", "8"),
];

/// The edges that come from the order of the commands' steps, as `COMMAND_ORCHESTRATED` there.
const COMMAND_ORCHESTRATED: &[(&str, &str)] = &[("1", "2"), ("5", "2"), ("8", "2"), ("8", "3")];

/// The primitives whose acquisition waits (a blocking `flock`).
const BLOCKING: &[&str] = &["2", "3", "4", "6", "7", "9"];

/// The functions that run a caller's closure while they hold a primitive. Derived from the
/// sources and compared, so a new one is seen.
#[rustfmt::skip]
const OPENERS: &[(&str, &str)] = &[
    ("claims_io::identity_document_lock", "3"),
    ("claims_io::record_gate_evidence", "2"),
    ("gate_evidence_recorders::record", "2"),
    ("git_transitions_5c_claims::guard_mutation_lock", "6"),
    ("git_transitions_5c_claims::identity_gap_lock", "4"),
    ("git_transitions_5c_claims::identity_lock", "3"),
    ("git_transitions_5c_claims::lifecycle_lock", "9"),
    ("git_transitions_5c_claims::with_flock", "?"),
    ("git_transitions_5d::owner_mutation", "5"),
    ("git_transitions_5e_claims::with_state_lock", "2"),
    ("git_transitions_5g2::request_plan_amendment_transaction_with", "9"),
    ("plan_guard::plan_approval_guard_lock", "7"),
    ("plan_guard::plan_approval_guarded_mutation", "1"),
    ("state_io::state_lock", "2"),
    ("state_io::state_transaction", "2"),
    ("step_a2b2::guarded", "1"),
    ("step_txn::publish", "2"),
    ("step_txn::publish_for_commit", "2"),
    ("step_txn::with_locks", "9"),
];

/// A lease held as a value: the function that takes it, the one that gives it back, the primitive.
const LEASES: &[(&str, &str, &str)] = &[
    ("acquire_guard", "release_guard", "5"),
    (
        "acquire_plan_approval_guard",
        "release_plan_approval_guard",
        "1",
    ),
    (
        "acquire_plan_approval_guard_values",
        "release_plan_approval_guard",
        "1",
    ),
];

/// The function whose whole body runs while a published claim (8) exists: it unlinks the claim at
/// its end, so the claim was there before.
const CLAIM_WINDOW: &str = "release_checkpoint";

// ---------------------------------------------------------------------------------------------
// Reading the sources.
// ---------------------------------------------------------------------------------------------

type Sources = BTreeMap<PathBuf, String>;

fn crates_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_owned()
}

/// The local crates the `workflow` binary is built from.
const CRATES: &[&str] = &["workflow", "workflow-core", "workflow-pyast"];

/// The local crates (packages without a `source`) that `workflow` reaches in a `Cargo.lock`. A
/// lock file does not tell a development dependency from the others, so it counts too.
fn linked_crates(lock: &str) -> BTreeSet<String> {
    let mut local = BTreeMap::new();
    for package in lock.split("[[package]]").skip(1) {
        if package.contains("\nsource = ") {
            continue;
        }
        // the first quoted text is the name; each dependency is "name" or "name version"
        let quoted = |text: &str| -> Vec<String> {
            let words = text.split('"').skip(1).step_by(2);
            words
                .map(|word| word.split(' ').next().unwrap().to_owned())
                .collect()
        };
        let dependencies = package.split_once("\ndependencies = [");
        let dependencies = dependencies.map_or_else(Vec::new, |(_, list)| quoted(list));
        local.insert(quoted(package).remove(0), dependencies);
    }
    let mut found = BTreeSet::new();
    let mut queue = vec!["workflow".to_owned()];
    while let Some(name) = queue.pop() {
        if let Some(dependencies) = local.get(&name) {
            if found.insert(name) {
                queue.extend(dependencies.iter().cloned());
            }
        }
    }
    found
}

/// Every product source of [`CRATES`].
fn sources() -> Sources {
    fn walk(dir: &Path, out: &mut Sources) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap();
            if path.is_dir() {
                walk(&path, out);
            } else if name.ends_with(".rs") && name != "tests.rs" && !is_shim_driver(&path) {
                out.insert(path.clone(), fs::read_to_string(&path).unwrap());
            }
        }
    }
    let mut out = Sources::new();
    for name in CRATES {
        walk(&crates_dir().join(name).join("src"), &mut out);
    }
    out
}

fn is_shim_driver(path: &Path) -> bool {
    let stem = path.file_stem().unwrap().to_str().unwrap();
    // a driver too, but product code takes one function from it, so the graph has it
    stem != "pyast_ops"
        && stem
            .split('_')
            .skip(1)
            .any(|part| part.trim_end_matches(|c: char| c.is_ascii_digit()) == "ops")
}

fn module_name(path: &Path) -> String {
    let stem = path.file_stem().unwrap().to_str().unwrap();
    if matches!(stem, "mod" | "lib" | "main") {
        let parent = path.parent().unwrap().file_name().unwrap();
        return parent.to_str().unwrap().to_owned();
    }
    stem.to_owned()
}

/// Identifiers, string literals (with their quotes) and single punctuation characters; `::` is
/// one token. Comments, lifetimes and character literals are dropped.
fn tokenize(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let at = |i: usize| chars.get(i).copied().unwrap_or('\0');
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
        } else if c == '/' && at(i + 1) == '/' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
        } else if c == '/' && at(i + 1) == '*' {
            let mut depth = 0;
            loop {
                match (at(i), at(i + 1)) {
                    ('/', '*') => (depth, i) = (depth + 1, i + 2),
                    ('*', '/') => (depth, i) = (depth - 1, i + 2),
                    _ => i += 1,
                }
                if depth == 0 || i >= chars.len() {
                    break;
                }
            }
        } else if word(c) {
            let start = i;
            while word(at(i)) {
                i += 1;
            }
            let name: String = chars[start..i].iter().collect();
            // a raw string: r"..", r#".."#, br".."; a prefixed plain one is a word and a string
            let mut hashes = i;
            while at(hashes) == '#' {
                hashes += 1;
            }
            if matches!(name.as_str(), "r" | "br" | "cr") && at(hashes) == '"' {
                let close: String = format!("\"{}", "#".repeat(hashes - i));
                let mut end = hashes + 1;
                while !close.chars().enumerate().all(|(k, c)| at(end + k) == c) {
                    end += 1;
                    assert!(end < chars.len(), "an open raw string");
                }
                let inner: String = chars[hashes + 1..end].iter().collect();
                out.push(format!("\"{inner}\""));
                i = end + close.len();
            } else {
                out.push(name);
            }
        } else if c == '"' {
            let start = i;
            i += 1;
            while at(i) != '"' {
                i += if at(i) == '\\' { 2 } else { 1 };
                assert!(i < chars.len(), "an open string");
            }
            i += 1;
            out.push(chars[start..i].iter().collect());
        } else if c == '\'' {
            if at(i + 1) == '\\' {
                i += 3;
                while at(i) != '\'' {
                    i += 1;
                }
                i += 1;
            } else if at(i + 2) == '\'' {
                i += 3;
            } else {
                i += 1; // a lifetime: its name follows
                while word(at(i)) {
                    i += 1;
                }
            }
        } else if c == ':' && at(i + 1) == ':' {
            out.push("::".into());
            i += 2;
        } else {
            out.push(c.to_string());
            i += 1;
        }
    }
    out
}

/// The position after the bracket that closes the one at `open`.
fn after_group(toks: &[String], open: usize) -> usize {
    let mut depth = 0;
    for (i, tok) in toks.iter().enumerate().skip(open) {
        match tok.as_str() {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
    }
    panic!(
        "an open bracket: {:?}",
        &toks[open..toks.len().min(open + 12)]
    );
}

/// The position after the item or statement at `i`: after its `;` or its first block, or at the
/// end of the block it is the last part of.
fn after_item(toks: &[String], mut i: usize) -> usize {
    while i < toks.len() {
        match toks[i].as_str() {
            "{" => return after_group(toks, i),
            "(" | "[" => i = after_group(toks, i),
            ";" => return i + 1,
            "}" => return i,
            _ => i += 1,
        }
    }
    i
}

/// Without the items and statements under `#[cfg(test)]`.
fn without_tests(toks: Vec<String>) -> Vec<String> {
    let test = ["#", "[", "cfg", "(", "test", ")", "]"];
    let mut out = Vec::with_capacity(toks.len());
    let mut i = 0;
    while i < toks.len() {
        if toks[i..].len() >= test.len() && test.iter().zip(&toks[i..]).all(|(a, b)| a == b) {
            i += test.len();
            while toks[i] == "#" {
                i = after_group(&toks, i + 1);
            }
            i = after_item(&toks, i);
        } else {
            out.push(toks[i].clone());
            i += 1;
        }
    }
    out
}

#[derive(Clone)]
struct Function {
    file: usize,
    name: String,
    /// The type of the `impl` or `trait` around it.
    owner: Option<String>,
    method: bool,
    /// The parameters that are functions.
    callbacks: Vec<String>,
    body: Range<usize>,
}

struct File {
    module: String,
    toks: Vec<String>,
    /// Its own name and every identifier in it.
    names: BTreeSet<String>,
    /// What each imported name stands for: the last two parts of its path.
    imports: HashMap<String, (String, String)>,
    /// The modules it imports everything from.
    globs: Vec<String>,
    /// The module `super` stands for.
    up: String,
}

/// A name in a function's body that may stand for a function.
struct Mention {
    at: usize,
    name: String,
    qualifier: Option<String>,
    method: bool,
    /// The arguments, when it is called.
    args: Option<Range<usize>>,
}

fn is_word(tok: &str) -> bool {
    tok.starts_with(|c: char| c.is_alphabetic() || c == '_')
}

/// `use` declarations, at any depth: name to (parent, item).
/// The modules imported whole are the second value. `up` is the module `super` stands for.
fn imports(toks: &[String], up: &str) -> (HashMap<String, (String, String)>, Vec<String>) {
    fn tree(
        toks: &[String],
        mut i: usize,
        prefix: &[String],
        out: &mut HashMap<String, (String, String)>,
        globs: &mut Vec<String>,
    ) -> usize {
        let mut path = prefix.to_vec();
        loop {
            match toks[i].as_str() {
                "{" => {
                    i += 1;
                    while toks[i] != "}" {
                        i = tree(toks, i, &path, out, globs);
                        if toks[i] == "," {
                            i += 1;
                        }
                    }
                    return i + 1;
                }
                "*" => {
                    globs.push(path.last().unwrap().clone());
                    return i + 1;
                }
                "::" => i += 1,
                word if is_word(word) => {
                    if word != "self" || path.is_empty() {
                        path.push(word.to_owned());
                    }
                    i += 1;
                    if toks[i] == "::" {
                        continue;
                    }
                    let item = path.last().unwrap().clone();
                    let parent = path.iter().rev().nth(1).cloned().unwrap_or_default();
                    let mut name = item.clone();
                    if toks[i] == "as" {
                        name = toks[i + 1].clone();
                        i += 2;
                    }
                    out.insert(name, (parent, item));
                    return i;
                }
                other => panic!("an unexpected {other:?} in a use tree"),
            }
        }
    }
    let (mut out, mut globs) = (HashMap::new(), Vec::new());
    for i in 0..toks.len() {
        // `use<'a>` in a return type is no import
        if toks[i] == "use" && toks[i + 1] != "<" {
            tree(toks, i + 1, &[], &mut out, &mut globs);
        }
    }
    let parents = out.values_mut().map(|(parent, _)| parent);
    for module in parents.chain(&mut globs).filter(|m| *m == "super") {
        *module = up.to_owned();
    }
    (out, globs)
}

/// The functions of a file, nested ones and methods included.
fn functions(file: usize, toks: &[String]) -> Vec<Function> {
    // the body of each impl and trait, with the type's name
    let mut owners: Vec<(Range<usize>, String)> = Vec::new();
    for i in 0..toks.len() {
        let starts_item = i == 0
            || matches!(
                toks[i - 1].as_str(),
                "}" | ";" | "]" | "unsafe" | "pub" | ")" | "{"
            );
        if matches!(toks[i].as_str(), "impl" | "trait") && starts_item {
            let mut head = i + 1;
            let mut name = String::new();
            let mut depth = 0;
            while toks[head] != "{" && toks[head] != ";" {
                match toks[head].as_str() {
                    "<" => depth += 1,
                    ">" if toks[head - 1] != "-" => depth -= 1,
                    "for" if depth == 0 => name.clear(),
                    "where" if depth == 0 => break,
                    word if depth == 0 && is_word(word) => name = word.to_owned(),
                    _ => {}
                }
                head += 1;
            }
            while toks[head] != "{" && toks[head] != ";" {
                head += 1;
            }
            if toks[head] == "{" {
                owners.push((head..after_group(toks, head), name));
            }
        }
    }
    let mut out = Vec::new();
    for i in 0..toks.len() {
        if toks[i] != "fn" || !is_word(&toks[i + 1]) {
            continue;
        }
        let mut open = i + 2;
        let mut depth = 0;
        while toks[open] != "(" || depth > 0 {
            match toks[open].as_str() {
                "<" => depth += 1,
                ">" if toks[open - 1] != "-" => depth -= 1,
                _ => {}
            }
            open += 1;
        }
        let close = after_group(toks, open);
        let mut end = close;
        while toks[end] != "{" && toks[end] != ";" {
            end = if toks[end] == "[" {
                after_group(toks, end)
            } else {
                end + 1
            };
        }
        if toks[end] == ";" {
            continue; // a declaration
        }
        let head = i..end;
        let is_fn = |t: &String| matches!(t.as_str(), "Fn" | "FnMut" | "FnOnce");
        // the type parameters bound to a function type
        let generic: BTreeSet<&str> = head
            .clone()
            .filter(|&k| toks[k + 1] == ":" && is_word(&toks[k]))
            .filter(|&k| {
                let mut k = k + 2;
                while toks[k] == "for" || toks[k] == "<" || toks[k] == ">" {
                    k += 1;
                }
                is_fn(&toks[k])
            })
            .map(|k| toks[k].as_str())
            .collect();
        let mut callbacks = Vec::new();
        let mut k = open + 1;
        while k < close - 1 {
            let start = k;
            let mut depth = 0;
            while k < close - 1 && (toks[k] != "," || depth > 0) {
                match toks[k].as_str() {
                    "(" | "[" => k = after_group(toks, k) - 1,
                    "<" => depth += 1,
                    ">" if toks[k - 1] != "-" => depth -= 1,
                    _ => {}
                }
                k += 1;
            }
            let param = &toks[start..k];
            if let Some(colon) = param.iter().position(|t| t == ":") {
                let ty = &param[colon + 1..];
                if ty.iter().any(is_fn) || ty.iter().any(|t| generic.contains(t.as_str())) {
                    callbacks.push(param[colon - 1].clone());
                }
            }
            k += 1;
        }
        out.push(Function {
            file,
            name: toks[i + 1].clone(),
            owner: owners
                .iter()
                .filter(|(range, _)| range.contains(&i))
                .min_by_key(|(range, _)| range.len())
                .map(|(_, name)| name.clone()),
            method: toks[open..close].iter().take(6).any(|t| t == "self"),
            callbacks,
            body: end..after_group(toks, end),
        });
    }
    out
}

fn mentions(toks: &[String], range: Range<usize>) -> Vec<Mention> {
    let locals: BTreeSet<&str> = range
        .clone()
        .filter(|&i| toks[i - 1] == "let")
        .map(|i| if toks[i] == "mut" { i + 1 } else { i })
        .map(|i| toks[i].as_str())
        .collect();
    let mut out = Vec::new();
    for i in range {
        if !is_word(&toks[i]) || toks[i - 1] == "fn" {
            continue;
        }
        let mut open = i + 1;
        if toks.get(open).is_some_and(|t| t == "::") && toks[open + 1] == "<" {
            let mut depth = 0;
            open += 1;
            loop {
                match toks[open].as_str() {
                    "<" => depth += 1,
                    ">" if toks[open - 1] != "-" => depth -= 1,
                    _ => {}
                }
                open += 1;
                if depth == 0 {
                    break;
                }
            }
        }
        let args = toks
            .get(open)
            .filter(|t| *t == "(")
            .map(|_| open + 1..after_group(toks, open) - 1);
        let method = toks[i - 1] == ".";
        if method && args.is_none() {
            continue; // a field
        }
        if args.is_none() && toks[i - 1] != "::" && locals.contains(toks[i].as_str()) {
            continue; // a variable
        }
        let qualifier = (toks[i - 1] == "::")
            .then(|| toks[i - 2].clone())
            .filter(|q| is_word(q));
        out.push(Mention {
            at: i,
            name: toks[i].clone(),
            qualifier,
            method,
            args,
        });
    }
    out
}

// ---------------------------------------------------------------------------------------------
// The analysis.
// ---------------------------------------------------------------------------------------------

type Edge = (String, String);

/// A stretch of a function's body that runs while a primitive is held.
struct Window {
    primitive: String,
    range: Range<usize>,
}

struct Analysis {
    files: Vec<Arc<File>>,
    fns: Vec<Function>,
    by_name: HashMap<String, Vec<usize>>,
    mentions: Vec<Vec<Mention>>,
    /// The functions each mention may stand for.
    targets: Vec<Vec<Vec<usize>>>,
    /// The primitives a call of the function can take.
    takes: Vec<BTreeSet<String>>,
    /// The primitives the function holds while it runs a closure of its caller. `?` is the one
    /// the caller names.
    opens: Vec<BTreeSet<String>>,
}

/// The primitive a call names: its only argument that is a string of one character.
fn literal(toks: &[String], args: &Range<usize>) -> Option<String> {
    toks[args.clone()]
        .iter()
        .find(|t| t.len() == 3 && t.starts_with('"'))
        .map(|t| t[1..2].to_owned())
}

type Parsed = (Arc<File>, Vec<Function>);

/// The `index`th source file, read.
fn parse(index: usize, path: &Path, text: &str) -> Parsed {
    let toks = without_tests(tokenize(text));
    let fns = functions(index, &toks);
    let module = module_name(path);
    let dir = path.parent().unwrap();
    let is_mod = path.file_stem().unwrap() == "mod";
    let up = if is_mod { dir.parent().unwrap() } else { dir };
    let up = up.file_name().unwrap().to_str().unwrap().to_owned();
    let (imports, globs) = imports(&toks, &up);
    let names = toks.iter().filter(|t| is_word(t)).cloned();
    let file = File {
        names: names.chain([module.clone()]).collect(),
        module,
        toks,
        imports,
        globs,
        up,
    };
    (Arc::new(file), fns)
}

fn parse_all(sources: &Sources) -> Vec<Parsed> {
    let numbered = sources.iter().enumerate();
    numbered
        .map(|(i, (path, text))| parse(i, path, text))
        .collect()
}

impl Analysis {
    fn new(parsed: Vec<Parsed>) -> Self {
        let mut files = Vec::new();
        let mut fns = Vec::new();
        for (file, functions) in parsed {
            files.push(file);
            fns.extend(functions);
        }
        let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, f) in fns.iter().enumerate() {
            by_name.entry(f.name.clone()).or_default().push(i);
        }
        let mut this = Analysis {
            mentions: Vec::new(),
            targets: Vec::new(),
            takes: vec![BTreeSet::new(); fns.len()],
            opens: vec![BTreeSet::new(); fns.len()],
            files,
            fns,
            by_name,
        };
        this.mentions = this
            .fns
            .iter()
            .map(|f| mentions(&this.files[f.file].toks, f.body.clone()))
            .map(|list| {
                list.into_iter()
                    .filter(|m| {
                        this.by_name.contains_key(&m.name)
                            || m.name == "PrimitiveHeld"
                            || m.name == "drop"
                    })
                    .collect()
            })
            .collect();
        this.targets = (0..this.fns.len())
            .map(|f| {
                this.mentions[f]
                    .iter()
                    .map(|m| this.resolve(f, m))
                    .collect()
            })
            .collect();
        this.propagate();
        this
    }

    fn toks(&self, f: usize) -> &[String] {
        &self.files[self.fns[f].file].toks
    }

    fn label(&self, f: usize) -> String {
        format!(
            "{}::{}",
            self.files[self.fns[f].file].module, self.fns[f].name
        )
    }

    fn site(&self, f: usize) -> Option<Site> {
        let module = &self.files[self.fns[f].file].module;
        SITES
            .iter()
            .find(|(m, name, _)| m == module && *name == self.fns[f].name)
            .map(|(_, _, site)| *site)
    }

    fn resolve(&self, f: usize, m: &Mention) -> Vec<usize> {
        let Some(all) = self.by_name.get(&m.name) else {
            return Vec::new();
        };
        let file = &self.files[self.fns[f].file];
        let pick = |test: &dyn Fn(&Function) -> bool| -> Vec<usize> {
            all.iter()
                .copied()
                .filter(|&i| test(&self.fns[i]))
                .collect()
        };
        let in_module = |module: &str, item: &str| -> Vec<usize> {
            let named = self.by_name.get(item).cloned().unwrap_or_default();
            named
                .into_iter()
                .filter(|&i| self.fns[i].owner.is_none())
                .filter(|&i| self.files[self.fns[i].file].module == module)
                .collect()
        };
        // a function a module re-exports is found by its name; another crate's has no module here
        let through = |module: &str, item: &str| -> Vec<usize> {
            let found = in_module(module, item);
            let ours =
                matches!(module, "crate" | "self") || self.files.iter().any(|f| f.module == module);
            if !found.is_empty() || !ours {
                return found;
            }
            let named = self.by_name.get(item).cloned().unwrap_or_default();
            named
                .into_iter()
                .filter(|&i| self.fns[i].owner.is_none())
                .collect()
        };
        if m.method {
            // a type the caller's file, or its module, names: `next` or `read` would else be
            // every type's
            return pick(&|g| {
                let known = |name: &str| file.names.contains(name);
                let owner = g.owner.as_deref().unwrap_or("");
                g.method && (known(owner) || known(&self.files[g.file].module))
            });
        }
        match &m.qualifier {
            Some(q) if q == "Self" => {
                let owner = &self.fns[f].owner;
                pick(&|g| &g.owner == owner && g.owner.is_some())
            }
            Some(q) if q.starts_with(char::is_uppercase) => {
                let name = file.imports.get(q).map_or(q, |(_, item)| item);
                pick(&|g| g.owner.as_ref() == Some(name))
            }
            Some(q) if q == "self" => in_module(&file.module, &m.name),
            Some(q) if q == "super" => through(&file.up, &m.name),
            Some(q) => through(file.imports.get(q).map_or(q, |(_, item)| item), &m.name),
            None => {
                let here = in_module(&file.module, &m.name);
                if !here.is_empty() {
                    return here;
                }
                match file.imports.get(&m.name) {
                    Some((parent, item)) => through(parent, item),
                    None => file
                        .globs
                        .iter()
                        .flat_map(|g| through(g, &m.name))
                        .collect(),
                }
            }
        }
    }

    /// `with_locks(.., None, ..)` takes no lifecycle lock.
    fn is_without_lifecycle(&self, f: usize, m: &Mention) -> bool {
        m.name == "with_locks"
            && m.args
                .as_ref()
                .is_some_and(|args| self.toks(f)[args.clone()].iter().any(|t| t == "None"))
    }

    /// `let name = |..| ..;` closures of a function, by name.
    fn closures(&self, f: usize) -> HashMap<&str, Range<usize>> {
        let toks = self.toks(f);
        let body = self.fns[f].body.clone();
        let mut out = HashMap::new();
        for i in body.clone() {
            if toks[i] != "let" {
                continue;
            }
            let name = if toks[i + 1] == "mut" { i + 2 } else { i + 1 };
            let mut start = name + 1;
            while start < body.end && !matches!(toks[start].as_str(), "=" | ";") {
                start += 1;
            }
            start += 1;
            if toks[start] == "move" {
                start += 1;
            }
            if toks[start] == "|" {
                out.insert(toks[name].as_str(), start..self.statement_end(f, start));
            }
        }
        out
    }

    /// The end of the statement `i` is in: its `;`, or the end of the block.
    fn statement_end(&self, f: usize, mut i: usize) -> usize {
        let toks = self.toks(f);
        while i < self.fns[f].body.end {
            match toks[i].as_str() {
                "(" | "[" | "{" => i = after_group(toks, i),
                ")" | "]" | "}" | ";" => return i,
                _ => i += 1,
            }
        }
        i
    }

    /// The mentions in a range, and in the local closures it names.
    fn mentions_in(&self, f: usize, range: &Range<usize>) -> Vec<usize> {
        let closures = self.closures(f);
        let mut ranges = vec![range.clone()];
        let mut seen = BTreeSet::new();
        let mut next = 0;
        while next < ranges.len() {
            for i in ranges[next].clone() {
                if let Some((name, range)) = closures.get_key_value(self.toks(f)[i].as_str()) {
                    if seen.insert(*name) {
                        ranges.push(range.clone());
                    }
                }
            }
            next += 1;
        }
        (0..self.mentions[f].len())
            .filter(|&m| ranges.iter().any(|r| r.contains(&self.mentions[f][m].at)))
            .collect()
    }

    fn windows(&self, f: usize) -> Vec<Window> {
        let toks = self.toks(f);
        let body = self.fns[f].body.clone();
        let mut out = Vec::new();
        for (m, targets) in self.mentions[f].iter().zip(&self.targets[f]) {
            let Some(args) = &m.args else { continue };
            // the arguments of a function that runs them while it holds a primitive
            for &g in targets {
                if self.is_without_lifecycle(f, m) {
                    continue;
                }
                for primitive in &self.opens[g] {
                    let primitive = if primitive == "?" {
                        literal(toks, args)
                    } else {
                        Some(primitive.clone())
                    };
                    if let Some(primitive) = primitive {
                        out.push(Window {
                            primitive,
                            range: args.clone(),
                        });
                    }
                }
            }
            // a guard value: from the end of its statement to its `drop` or the end of the block
            let guard = if m.name == "acquire_state_lock" {
                Some("2".to_owned())
            } else if m.qualifier.as_deref() == Some("PrimitiveHeld") && m.name == "new" {
                Some(literal(toks, args).unwrap_or_else(|| "?".into()))
            } else {
                None
            };
            let end = self.statement_end(f, m.at);
            if let Some(primitive) = guard {
                let mut start = m.at;
                while !matches!(toks[start].as_str(), ";" | "{" | "}") {
                    start -= 1;
                }
                if toks[start + 1] == "let" {
                    let name = (start + 2..m.at)
                        .take_while(|&i| toks[i] != "=")
                        .filter(|&i| is_word(&toks[i]))
                        .last()
                        .map(|i| toks[i].clone());
                    let mut close = end;
                    while toks[close] == ";" {
                        close = self.statement_end(f, close + 1);
                    }
                    let dropped = self.mentions[f].iter().find(|d| {
                        (end..close).contains(&d.at)
                            && d.name == "drop"
                            && Some(&toks[d.at + 2]) == name.as_ref()
                    });
                    let close = dropped.map_or(close, |d| d.at);
                    out.push(Window {
                        primitive,
                        range: end..close,
                    });
                }
            }
            // a lease: to the call that gives it back, or to the end of the function
            for (acquire, release, primitive) in LEASES {
                if m.name == *acquire && toks[end] == ";" {
                    let back = self.mentions[f]
                        .iter()
                        .find(|r| r.at > end && r.name == *release)
                        .map_or(body.end, |r| r.at);
                    out.push(Window {
                        primitive: (*primitive).into(),
                        range: end..back,
                    });
                }
            }
        }
        if self.fns[f].name == CLAIM_WINDOW {
            out.push(Window {
                primitive: "8".into(),
                range: body,
            });
        }
        out
    }

    /// `takes` and `opens`, to their fixed point.
    fn propagate(&mut self) {
        for f in 0..self.fns.len() {
            if let Some(Takes(primitive, _)) = self.site(f) {
                self.takes[f].insert(primitive.into());
            }
        }
        loop {
            let mut changed = false;
            for f in 0..self.fns.len() {
                let mut all = self.takes[f].clone();
                for (m, targets) in self.mentions[f].iter().zip(&self.targets[f]) {
                    if !self.is_without_lifecycle(f, m) {
                        all.extend(targets.iter().flat_map(|&g| self.takes[g].iter().cloned()));
                    }
                }
                changed |= all.len() > self.takes[f].len();
                self.takes[f] = all;
            }
            for f in 0..self.fns.len() {
                if self.fns[f].callbacks.is_empty() {
                    continue;
                }
                let toks = self.toks(f);
                let closures = self.closures(f);
                let mut opened = self.opens[f].clone();
                for w in self.windows(f) {
                    let mut ranges = vec![w.range.clone()];
                    for i in w.range.clone() {
                        ranges.extend(closures.get(toks[i].as_str()).cloned());
                    }
                    if ranges
                        .into_iter()
                        .flatten()
                        .any(|i| self.fns[f].callbacks.contains(&toks[i]))
                    {
                        opened.insert(w.primitive);
                    }
                }
                changed |= opened.len() > self.opens[f].len();
                self.opens[f] = opened;
            }
            if !changed {
                return;
            }
        }
    }

    /// Every edge, with the places that prove it.
    fn edges(&self) -> BTreeMap<Edge, BTreeSet<String>> {
        let mut out: BTreeMap<Edge, BTreeSet<String>> = BTreeMap::new();
        for f in 0..self.fns.len() {
            for w in self.windows(f) {
                if w.primitive == "?" {
                    continue; // counted at the callers, which name it
                }
                for m in self.mentions_in(f, &w.range) {
                    let mention = &self.mentions[f][m];
                    if self.is_without_lifecycle(f, mention) {
                        continue;
                    }
                    for &g in &self.targets[f][m] {
                        for taken in &self.takes[g] {
                            out.entry((w.primitive.clone(), taken.clone()))
                                .or_default()
                                .insert(format!("{} -> {}", self.label(f), self.label(g)));
                        }
                    }
                }
            }
        }
        out
    }

    // -- the checks -------------------------------------------------------------------------------

    fn check_sites(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        for (file, f) in self.files.iter().enumerate() {
            for i in 0..f.toks.len() {
                if !is_lock_call(&f.toks, i) {
                    continue;
                }
                let holder = (0..self.fns.len())
                    .filter(|&g| self.fns[g].file == file && self.fns[g].body.contains(&i))
                    .min_by_key(|&g| self.fns[g].body.len());
                let Some(holder) = holder else {
                    // the declaration of the system call
                    if !(f.module == "sys_access" && f.toks[i] == "linkat") {
                        out.push(format!("{}: {} outside a function", f.module, f.toks[i]));
                    }
                    continue;
                };
                match self.site(holder) {
                    Some(_) => {
                        seen.insert(holder);
                    }
                    None => out.push(format!("{} calls {}", self.label(holder), f.toks[i])),
                }
            }
        }
        for (module, name, site) in SITES {
            let mut called = false;
            let mut found = (0..self.fns.len())
                .filter(|&f| self.fns[f].name == *name)
                .filter(|&f| self.files[self.fns[f].file].module == *module)
                .peekable();
            if found.peek().is_none() {
                out.push(format!("{module}::{name} does not exist"));
            }
            for f in found {
                let body = &self.toks(f)[self.fns[f].body.clone()];
                match site {
                    Takes(primitive, path) => {
                        if !body.iter().any(|t| t == path) {
                            out.push(format!("{module}::{name} does not lock {path}"));
                        }
                        if !UNRECORDED.contains(name)
                            && !body.iter().any(|t| *t == format!("\"{primitive}\""))
                        {
                            out.push(format!("{module}::{name} is not recorded as {primitive}"));
                        }
                    }
                    Shared => {
                        for (g, _) in self.callers(f) {
                            if !matches!(self.site(g), Some(Takes(..))) {
                                out.push(format!("{} calls {name}", self.label(g)));
                            }
                        }
                    }
                    Outside(_) => {}
                }
                called |= seen.contains(&f);
            }
            if !called && !matches!(site, Takes(..)) {
                out.push(format!("{module}::{name} makes no lock call any more"));
            }
        }
        out
    }

    /// The functions that mention `f`, with the mention.
    fn callers(&self, f: usize) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        for (g, targets) in self.targets.iter().enumerate() {
            for (m, targets) in targets.iter().enumerate() {
                if targets.contains(&f) {
                    out.push((g, m));
                }
            }
        }
        out
    }

    fn check_openers(&self) -> Vec<String> {
        let found: BTreeSet<(String, String)> = (0..self.fns.len())
            .flat_map(|f| {
                self.opens[f]
                    .iter()
                    .map(move |p| (self.label(f), p.clone()))
            })
            .collect();
        let declared: BTreeSet<(String, String)> = OPENERS
            .iter()
            .map(|(name, p)| (name.to_string(), p.to_string()))
            .collect();
        found
            .symmetric_difference(&declared)
            .map(|(name, p)| format!("{name} runs a closure under {p}: not as declared"))
            .collect()
    }

    fn check_edges(&self) -> Vec<String> {
        let edges = self.edges();
        let declared: BTreeSet<Edge> = set(CODE_DERIVABLE);
        let found: BTreeSet<Edge> = edges.keys().cloned().collect();
        let mut out: Vec<String> = found
            .difference(&declared)
            .map(|e| format!("{} is taken under {}: {:?}", e.1, e.0, edges[e]))
            .collect();
        out.extend(
            declared
                .difference(&found)
                .map(|e| format!("no code takes {} under {} any more", e.1, e.0)),
        );
        out
    }

    /// No loop around a publication, up every chain of callers.
    fn check_single_attempt(&self) -> Vec<String> {
        let mut out = Vec::new();
        for (_, name, primitive) in SITES.iter().filter_map(|(m, n, s)| match s {
            Takes(p @ ("1" | "5" | "8"), _) => Some((m, n, p)),
            _ => None,
        }) {
            let start = self.by_name.get(*name).cloned().unwrap_or_default();
            let mut seen: BTreeSet<usize> = start.iter().copied().collect();
            let mut queue = start;
            for &f in &queue {
                let toks = self.toks(f);
                let shared = |i: usize| {
                    let mut at = self.mentions[f].iter().zip(&self.targets[f]);
                    at.any(|(m, targets)| {
                        m.at == i && targets.iter().any(|&g| self.site(g) == Some(Shared))
                    })
                };
                let retried = |i: usize| (is_lock_call(toks, i) || shared(i)) && self.in_loop(f, i);
                if self.fns[f].body.clone().any(retried) {
                    out.push(format!("{} retries {primitive}", self.label(f)));
                }
            }
            while let Some(f) = queue.pop() {
                for (g, m) in self.callers(f) {
                    if self.in_loop(g, self.mentions[g][m].at) {
                        out.push(format!(
                            "{} retries {primitive} through {}",
                            self.label(g),
                            self.label(f)
                        ));
                    }
                    if seen.insert(g) {
                        queue.push(g);
                    }
                }
            }
        }
        out
    }

    fn in_loop(&self, f: usize, at: usize) -> bool {
        let toks = self.toks(f);
        self.fns[f].body.clone().any(|i| {
            if !matches!(toks[i].as_str(), "loop" | "while" | "for") || toks[i + 1] == "<" {
                return false;
            }
            let mut open = i + 1;
            while toks[open] != "{" {
                open = if matches!(toks[open].as_str(), "(" | "[") {
                    after_group(toks, open)
                } else {
                    open + 1
                };
            }
            // the condition of a `while` runs again too
            let start = if toks[i] == "while" { i } else { open };
            (start..after_group(toks, open)).contains(&at)
        })
    }

    fn failures(&self) -> Vec<String> {
        let mut out = self.check_sites();
        out.extend(self.check_openers());
        out.extend(self.check_edges());
        out.extend(self.check_single_attempt());
        out
    }
}

/// A call that takes a lock, or records one: `flock` by any of its names, a hard link, an
/// exclusive creation, and the registry of held primitives.
fn is_lock_call(toks: &[String], i: usize) -> bool {
    let next = |k: usize| toks.get(i + k).map_or("", String::as_str);
    let before = |k: usize| i.checked_sub(k).map_or("", |j| toks[j].as_str());
    if next(1) != "(" || before(1) == "fn" {
        return false;
    }
    match toks[i].as_str() {
        "flock_blocking"
        | "flock_nonblocking"
        | "link"
        | "link_follow"
        | "hard_link"
        | "linkat"
        | "flock"
        | "fcntl"
        | "try_lock"
        | "lock_shared"
        | "try_lock_shared"
        | "lock_exclusive"
        | "note_primitive_acquired" => true,
        "create_new" => next(2) == "true",
        // `File::lock`; a stream's lock is held for one write
        "lock" => {
            let stream = before(2) == ")" && ["stderr", "stdout", "stdin"].contains(&before(4));
            before(1) == "." && next(2) == ")" && !stream
        }
        "new" => before(1) == "::" && before(2) == "PrimitiveHeld",
        _ => false,
    }
}

fn set(edges: &[(&str, &str)]) -> BTreeSet<Edge> {
    edges
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
}

// ---------------------------------------------------------------------------------------------
// The tests.
// ---------------------------------------------------------------------------------------------

/// The plan's edge table: the one fenced block that starts at the plan-approval guard lock and
/// ends at the identity-gap lock (`parse_declared_raw_edges_from_plan`).
fn plan_edges() -> BTreeSet<Edge> {
    let path = crates_dir().join("../../payload/docs/ai-workflow/WORKFLOW_V2_PLAN.md");
    let text = fs::read_to_string(path).unwrap();
    let tables: Vec<&str> = text
        .split("```text\n")
        .skip(1)
        .map(|rest| rest.split("\n```").next().unwrap())
        .filter(|block| block.contains("(7) PLAN_APPROVAL_MUTATION.guardlock"))
        .filter(|block| block.contains("(4) identity-gap.lock"))
        .collect();
    let &[table] = &tables[..] else {
        panic!("one edge table, found {}", tables.len());
    };
    // "(7) NAME ─→ .. (1) NAME": a number in brackets, an arrow, the next number in brackets
    let number = |text: &str| -> Option<String> {
        text.match_indices('(').find_map(|(i, _)| {
            let inner = text[i + 1..].split(')').next()?;
            (inner.len() == 1 && inner.starts_with(|c: char| c.is_ascii_digit()))
                .then(|| inner.into())
        })
    };
    table
        .lines()
        .filter(|line| line.starts_with('('))
        .filter_map(|line| {
            let (from, to) = line.split_once('→')?;
            Some((number(from)?, number(to)?))
        })
        .collect()
}

/// Whether the blocking edges have a cycle: taking away the nodes nothing points to must leave
/// none.
fn blocking_cycle(edges: &BTreeSet<Edge>) -> bool {
    let mut left: BTreeSet<&Edge> = edges
        .iter()
        .filter(|(_, to)| BLOCKING.contains(&to.as_str()))
        .collect();
    loop {
        let before = left.len();
        let targets: BTreeSet<&String> = left.iter().map(|(_, to)| to).collect();
        left.retain(|(from, _)| targets.contains(from));
        if left.len() == before {
            return before > 0;
        }
    }
}

/// `test_completeness_arm_*` and `test_graph_arm_*`, on the sources as they are.
#[test]
fn every_lock_is_declared_and_taken_in_the_global_order() {
    let analysis = Analysis::new(parse_all(&sources()));
    let failures = analysis.failures();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A new local crate of the `workflow` binary must be added to [`CRATES`], or its locks would go
/// unread.
#[test]
fn every_local_crate_of_the_product_is_read() {
    let lock = fs::read_to_string(crates_dir().join("../Cargo.lock")).unwrap();
    let listed: BTreeSet<String> = CRATES.iter().map(|&name| name.to_owned()).collect();
    assert_eq!(linked_crates(&lock), listed);
    // the check sees a new one, of `workflow` or further down
    for of in ["workflow", "workflow-core"] {
        let entry = format!("name = \"{of}\"\nversion = \"0.0.0\"\ndependencies = [\n");
        assert!(lock.contains(&entry));
        let changed = lock.replace(&entry, &format!("{entry} \"workflow-new\",\n"))
            + "\n[[package]]\nname = \"workflow-new\"\nversion = \"0.0.0\"\n";
        let mut expected = listed.clone();
        expected.insert("workflow-new".into());
        assert_eq!(linked_crates(&changed), expected, "a dependency of {of}");
    }
    // but not a crate that only another product uses
    let other = lock.clone()
        + "\n[[package]]\nname = \"another-product\"\nversion = \"0.0.0\"\ndependencies = [\n \"workflow-core\",\n]\n";
    assert_eq!(linked_crates(&other), listed);
}

/// The declared edges are the plan's sixteen, nine of them blocking, in an order without a cycle.
#[test]
fn the_declared_order_is_the_plan_s_and_cannot_deadlock() {
    let plan = plan_edges();
    let declared: BTreeSet<Edge> = set(CODE_DERIVABLE)
        .union(&set(COMMAND_ORCHESTRATED))
        .cloned()
        .collect();
    assert_eq!(declared, plan);
    assert_eq!(plan.len(), 16);
    let blocking = |e: &&Edge| BLOCKING.contains(&e.1.as_str());
    assert_eq!(plan.iter().filter(blocking).count(), 9);
    assert!(!blocking_cycle(&plan));
    // the check sees a cycle: the state lock before the lifecycle lock
    let mut wrong = plan.clone();
    wrong.insert(("2".into(), "9".into()));
    assert!(blocking_cycle(&wrong));
    // the identity-gap lock (4) stands alone
    assert!(plan.iter().all(|(from, to)| from != "4" && to != "4"));
}

/// The drivers of the parity shim are left out of the graph, so no product code may call them. The
/// uses there are: by `pyast_ops`, itself a driver, and by the steps' hidden fixture runner, for
/// its canned `gh`.
#[test]
fn no_product_code_calls_a_shim_driver() {
    let mut uses = BTreeSet::new();
    for (path, text) in sources() {
        let toks = without_tests(tokenize(&text));
        for i in 1..toks.len() {
            let driver = is_word(&toks[i]) && is_shim_driver(Path::new(&toks[i]));
            if driver && toks[i - 1] != "mod" && toks.get(i + 1).is_some_and(|t| t == "::") {
                uses.insert((module_name(&path), toks[i].clone()));
            }
        }
    }
    uses.retain(|(module, _)| module != "workflow-core-parity-shim");
    let known = [
        ("pyast_ops", "fingerprint_ops"),
        ("pyast_ops", "pure_state_ops"),
        ("step_a2e", "git_transitions_5f_ops"),
    ];
    assert_eq!(uses, set(&known));
}

/// A change of the sources in memory: a text of one file replaced, or a function added to it.
enum Change {
    Replace(&'static str, &'static str),
    Add(&'static str),
}
use Change::{Add, Replace};

/// The regressions of both Python scripts, and the shapes only the Rust has: each change gives a
/// failure that names it, and the harmless twin of a change gives none.
#[test]
fn a_lock_taken_in_the_wrong_order_or_undeclared_is_found() {
    #[rustfmt::skip]
    let cases: &[(&str, &str, Change, Option<&str>)] = &[
        ("an edge against the order, closure in closure", "git_transitions_5c_claims",
         Add(r#"fn added(git: G, root: &Path) -> R<()> {
             identity_lock(root, || guard_mutation_lock(git, root, "w", || Ok(()))) }"#),
         Some("6 is taken under 3")),
        ("through another function, under a guard value", "step_txn",
         Add(r#"fn added(root: &Path) { let _lock = acquire_state_lock(root, p).unwrap(); later(root); }
             fn later(root: &Path) { lifecycle_lock(git, root, "w", || Ok(())); }"#),
         Some("9 is taken under 2")),
        ("the guard value dropped before", "step_txn",
         Add(r#"fn added(root: &Path) { let lock = acquire_state_lock(root, p).unwrap(); drop(lock); later(root); }
             fn later(root: &Path) { lifecycle_lock(git, root, "w", || Ok(())); }"#),
         None),
        ("the guard value of an inner block", "step_txn",
         Add(r#"fn added(root: &Path) { { let _lock = acquire_state_lock(root, p).unwrap(); } later(root); }
             fn later(root: &Path) { lifecycle_lock(git, root, "w", || Ok(())); }"#),
         None),
        ("under a lease", "git_transitions_5e_claims",
         Add(r#"fn added(root: &Path) { let lease = d::acquire_guard(git, root); c::lifecycle_lock(git, root, "w", || Ok(()));
             d::release_guard(git, root, &lease); }"#),
         Some("9 is taken under 5")),
        ("after the lease is given back", "git_transitions_5e_claims",
         Add(r#"fn added(root: &Path) { let lease = d::acquire_guard(git, root); d::release_guard(git, root, &lease);
             c::lifecycle_lock(git, root, "w", || Ok(())); }"#),
         None),
        ("under the plan-approval lease", "step_a2b2",
         Add(r#"fn added(root: &Path) { let lease = acquire_plan_approval_guard(root); write_worktree_identity(root);
             release_plan_approval_guard(root, &lease); }
             fn write_worktree_identity(root: &Path) { crate::git_transitions_5c_claims::write_worktree_identity(root); }"#),
         Some("3 is taken under 1")),
        ("in a step that holds the lifecycle lock", "step_a2c",
         Add(r#"fn added(root: &Path) { with_locks(git, temp, root, Some("w"), |txn| crate::git_transitions_5c_claims::lifecycle_lock(git, root, "w", || Ok(()))); }"#),
         Some("9 is taken under 9")),
        ("in a step that holds none", "step_a2c",
         Add(r#"fn added(root: &Path) { with_locks(git, temp, root, None, |txn| crate::git_transitions_5c_claims::lifecycle_lock(git, root, "w", || Ok(()))); }"#),
         None),
        ("in a closure with a name", "step_a2c",
         Add(r#"fn added(root: &Path) { let write = |txn| crate::git_transitions_5c_claims::lifecycle_lock(git, root, "w", || Ok(())); 
             with_locks(git, temp, root, None, |txn| txn.publish(write)); }"#),
         Some("9 is taken under 2")),
        ("the claim's two locks swapped", "git_transitions_5e_claims",
         Replace("c::lifecycle_lock(git, repo_root, work_item_id, || {\n        with_state_lock(repo_root, || {",
                 "with_state_lock(repo_root, || {\n        c::lifecycle_lock(git, repo_root, work_item_id, || {"),
         Some("9 is taken under 2")),
        ("the claim published outside the state lock", "git_transitions_5e_claims",
         Replace("            d::claim_or_refuse(git, temp, repo_root, work_item_id, &record)\n", "            Ok(record)\n"),
         Some("no code takes 8 under 2 any more")),
        ("the retention lock under a primitive", "step_txn",
         Add(r#"fn added(dir: &File, root: &Path) { let _lock = acquire_state_lock(root, p).unwrap(); crate::retention::apply::lock(dir, "x"); }"#),
         Some("R is taken under 2")),
        ("a new lock", "step_txn",
         Add("fn added(f: &File) { f.lock_shared().unwrap(); }"),
         Some("step_txn::added calls lock_shared")),
        ("a new lock file", "step_txn",
         Add("fn added(p: &Path) { OpenOptions::new().write(true).create_new(true).open(p); }"),
         Some("step_txn::added calls create_new")),
        ("a new caller of a shared lock call", "git_transitions_5c_claims",
         Add(r#"fn added(p: &Path) -> R<()> { with_flock(p, true, "6", || Ok(())) }"#),
         Some("git_transitions_5c_claims::added calls with_flock")),
        ("a new function that runs a closure under a lock", "git_transitions_5c_claims",
         Add("fn added<T>(root: &Path, body: impl FnOnce() -> R<T>) -> R<T> { identity_lock(root, body) }"),
         Some("git_transitions_5c_claims::added runs a closure under 3")),
        ("a lock recorded as another one", "git_transitions_5c_claims",
         Replace(r#"with_flock(&path, true, "6", body)"#, r#"with_flock(&path, true, "7", body)"#),
         Some("guard_mutation_lock is not recorded as 6")),
        ("a lock on another file", "git_transitions_5c_claims",
         Replace("b::lifecycle_lock_path(git", "b::guard_mutation_lock_path(git"),
         Some("lifecycle_lock does not lock lifecycle_lock_path")),
        ("a publication retried where it is made", "git_transitions_5b",
         Replace("crate::claims_io::publish_claim_exclusive(&path, body, Some(lease), temp)?;",
                 "while crate::claims_io::publish_claim_exclusive(&path, body, Some(lease), temp).is_err() {}"),
         Some("git_transitions_5b::publish_guard retries 5")),
        ("a publication retried by a caller", "git_transitions_5d",
         Add("fn added() { for _ in 0..3 { once(); } } fn once() { claim_or_refuse(); }"),
         Some("git_transitions_5d::added retries 8 through")),
    ];
    let sources = sources();
    let plain = parse_all(&sources);
    let check = |(what, module, change, expected): &(&str, &str, Change, Option<&str>)| {
        let mut changed = plain.clone();
        let (i, (path, text)) = sources
            .iter()
            .enumerate()
            .find(|(_, (path, _))| module_name(path) == *module)
            .unwrap();
        let text = match change {
            Replace(from, to) => {
                assert!(text.contains(from), "{what}: the text to change is gone");
                text.replacen(from, to, 1)
            }
            Add(function) => format!("{text}\n{function}"),
        };
        changed[i] = parse(i, path, &text);
        let failures = Analysis::new(changed).failures();
        match expected {
            Some(expected) => assert!(
                failures.iter().any(|f| f.contains(expected)),
                "{what}: {expected:?} is not in {failures:#?}"
            ),
            None => assert!(failures.is_empty(), "{what}: {failures:#?}"),
        }
    };
    std::thread::scope(|scope| {
        for part in cases.chunks(cases.len().div_ceil(4)) {
            scope.spawn(|| part.iter().for_each(check));
        }
    });
}
