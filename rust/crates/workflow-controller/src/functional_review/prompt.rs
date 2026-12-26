//! What the tester is told: the limits of its sandbox, the locations that it may write, and its
//! prompt.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use workflow_core::pyfmt::os::path_text;
use workflow_core::pyfmt::{is_space, py_repr_str};

use super::checklist::Flow;
use super::results::RESULTS_FILE;
use super::{REASON_DEFECT, REASON_ENVIRONMENT};

/// The limits that the Claude tester's sandbox states.
pub const SANDBOX_LIMITS: [&str; 8] = [
    "no network access and no connection to a host socket",
    "no real GitHub: `gh` is a stand-in that refuses and logs, so a flow that needs a pull request or any forge \
     call cannot run",
    "no real `claude`, `codex` or `ssh`: each is a stand-in that refuses and logs",
    "a `PATH` of the sandbox's `bin/` and the system directories, with no other tool",
    "the product clone is read-only: no flow may write inside it, except the writable locations listed",
    "the launcher that makes a new user or PID namespace (`unshare --user ... --pid`; for example, in the \
     Controller's own test runner, `python3 tools/run_tests.py --namespace require`) has been refused in this \
     sandbox: a flow that needs it tries the launcher once, and if it is refused the flow is `failed` with \
     `reason` `environment`, its summary quotes the launcher's message, and the tester neither retries it nor \
     works around it (an operator runs the flow on the host). The refusal shows as `Operation not permitted` from \
     `unshare`, as `no PID namespace here` from `--namespace require`, or silently: the default `--namespace auto` \
     prints `running the shards without a PID namespace` or ends with `namespace: none (<reason>)` and goes on \
     unwrapped and green, and a namespace test is skipped with `no PID namespace on this host`. A flow that proves \
     a namespace's isolation is `passed` only on evidence that the namespace was used (the run's summary line is \
     exactly `namespace: isolated`, or `isolated for N of M shards` with N above 0 and the flow's module in a \
     wrapped shard, never `isolated for 0 of M shards`; or the proof test ran and was not skipped); otherwise it is \
     `failed` with `reason` `environment` and the message or skip text quoted",
    "a writable location in the clone is a link to a folder outside it: a tool that deletes and recreates the \
     linked folder (`shutil.rmtree('build')`, `rm -rf build`) is refused on the link, a sandbox limit \
     (`environment`), not a product `defect`",
    "writes go to the output folder and the scratch `HOME`, `XDG_*` directories and `TMPDIR`",
];

/// The limits that both testers' sandboxes state, word for word.
pub const SHARED_SANDBOX_LIMITS: &[&str] = SANDBOX_LIMITS.split_at(6).0;

/// The note for the checklist's writer. The tester is not chosen yet, so it has only the limits that
/// both testers share.
pub fn sandbox_limits_note() -> String {
    format!(
        "The Controller's functional tester runs each flow in a sandbox with these limits: {}. Prefer flows that \
         run offline against the fake `gh` and a scratch origin. Put the commands a flow needs on the host in a \
         fenced block opened with ```host-rerun, one command per line, and the commands every flow needs first in \
         one ```host-setup block of the section; a command written only in prose is never run by the Controller on \
         the host, and a flow shown as a table row cannot hold a block, so write it as a paragraph, heading or \
         numbered item. Write a fence at three spaces of indentation or less (a two-digit numbered item or a \
         nested list item conventionally indents four, which the reader refuses).",
        SHARED_SANDBOX_LIMITS.join("; ")
    )
}

/// A `.gitignore` line that is no writable location, and why.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RefusedPattern {
    pub pattern: String,
    pub reason: String,
}

/// The directories that the tester may write inside the clone, from the text of the root
/// `.gitignore`: the lines that name one directory at the root, without a glob or a negation, that is
/// not `.git` and holds no path of the manifest. Every other line is refused once, with the reason.
pub fn derive_writable_locations<P: AsRef<OsStr>>(
    gitignore: &str,
    manifest_paths: &[P],
) -> (Vec<String>, Vec<RefusedPattern>) {
    let tracked = |name: &str| {
        manifest_paths.iter().any(|path| {
            let path = path.as_ref().as_bytes();
            let end = path.iter().rposition(|b| *b != b'/').map_or(0, |i| i + 1);
            let rest = path[..end].strip_prefix(name.as_bytes());
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(b"/"))
        })
    };
    let mut admitted: Vec<String> = Vec::new();
    let mut refused = Vec::new();
    let mut seen = HashSet::new();
    for raw in gitignore.split('\n') {
        let line = raw.trim_end_matches(is_space);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let name = line.strip_prefix('/').unwrap_or(line);
        let name = name.strip_suffix('/').unwrap_or_default();
        let reason = if line.starts_with('!') {
            "a negation".to_owned()
        } else if line.contains(['*', '?', '[', '\\']) {
            "a glob".to_owned()
        } else if !line.ends_with('/') {
            "a file pattern, not a directory (no trailing slash)".to_owned()
        } else if name.is_empty() || name.contains('/') {
            "not a single directory at the root".to_owned()
        } else if matches!(name, ".git" | "." | "..") {
            format!("names {}", py_repr_str(name))
        } else if tracked(name) {
            "names or holds a tracked path".to_owned()
        } else {
            if !admitted.iter().any(|known| known == name) {
                admitted.push(name.to_owned());
            }
            continue;
        };
        if seen.insert(line) {
            refused.push(RefusedPattern {
                pattern: line.to_owned(),
                reason,
            });
        }
    }
    (admitted, refused)
}

/// What the prompt says besides the flows.
#[derive(Clone, Copy, Debug)]
pub struct PromptFacts<'a> {
    pub clone_dir: &'a Path,
    pub output_dir: &'a Path,
    pub head: &'a str,
    pub checklist_blob: &'a str,
    pub writable: &'a [String],
    pub refused: &'a [RefusedPattern],
    pub timeout_seconds: i64,
    /// [`SANDBOX_LIMITS`], unless the harness has its own.
    pub limits: &'a [&'a str],
}

fn or_none(items: Vec<String>, separator: &str) -> String {
    if items.is_empty() {
        "none".to_owned()
    } else {
        items.join(separator)
    }
}

/// The independent tester's prompt.
pub fn tester_prompt(flows: &[Flow], sandbox: &PromptFacts) -> String {
    let limits: String = sandbox.limits.iter().map(|l| format!("- {l}\n")).collect();
    let writable = sandbox.writable.iter().map(|name| format!("{name}/"));
    let refused = sandbox.refused.iter();
    let refused = refused.map(|item| format!("`{}` ({})", item.pattern, item.reason));
    let mut text = format!(
        "You are an independent functional tester. Run each flow of the checklist below against the repository \
         clone, judge it, and report the result of every flow.\n\
         \n\
         Clone (read-only): {clone}\n\
         Tested head: {head}\n\
         Checklist blob: {blob}\n\
         Output folder (writable): {output}\n\
         Time limit: {seconds} seconds for the whole run.\n\
         \n\
         ## Sandbox limits\n\
         \n\
         {limits}\
         \n\
         Writable locations in the clone root, each a link to a folder outside the clone: {writable}\n\
         Refused as writable locations (so a flow that writes there is `environment`): {refused}\n\
         \n\
         ## Rules\n\
         \n\
         - Use only the shell. Write `RESULTS.json` and the logs with shell redirection, inside the output folder.\n\
         - Any copy of the clone (for example to build or install) is made from the clone unchanged, with `cp -a`, \
         under your `TMPDIR`. A writable location in the clone is a link, and a copy of it would share the \
         clone's folder: right after `cp -a <clone> <copy>`, replace each of them in the copy with an empty \
         directory that holds what the clone's folder holds, `rm <copy>/<name> && mkdir <copy>/<name> && \
         cp -a <clone>/<name>/. <copy>/<name>/`, so two copies never meet in one folder. No flow edits product \
         source, the checklist or anything under `.git`. A copy that is edited, except by that step, is a tester \
         fault.\n\
         - Never choose flow ids: use exactly the ids below. A flow the sandbox cannot run is `failed` with \
         `reason` `{REASON_ENVIRONMENT}`, never `{REASON_DEFECT}`, and its summary names what was missing.\n\
         \n\
         ## Result format\n\
         \n\
         Write `{RESULTS_FILE}` in the output folder: a JSON list with at most one entry per flow:\n\
         `{{\"flow_id\": \"flow-1\", \"status\": \"passed\" | \"failed\", \"summary\": \"...\", \"log\": \"flow-1.log\"}}`.\n\
         `log` is the name of a file you wrote in the output folder, never a symlink. A `failed` entry also \
         carries `reason`: `{REASON_DEFECT}` (the product did not behave as the flow expects) or \
         `{REASON_ENVIRONMENT}` (the flow could not be run or judged in the sandbox). A `passed` entry carries \
         no `reason`.\n\
         \n\
         ## Flows\n",
        clone = path_text(sandbox.clone_dir),
        head = sandbox.head,
        blob = sandbox.checklist_blob,
        output = path_text(sandbox.output_dir),
        seconds = sandbox.timeout_seconds,
        writable = or_none(writable.collect(), ", "),
        refused = or_none(refused.collect(), "; "),
    );
    for flow in flows {
        text += &format!(
            "\n### {} (checklist label {})\n\n{}\n",
            flow.flow_id, flow.label, flow.text
        );
    }
    text
}
