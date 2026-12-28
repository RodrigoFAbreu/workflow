//! The operation of what `functional_review` prepares and checks around a tester's run:
//! `functional.run`, a list of `[NAME, ARG, ...]`.
//! `rust/parity/components/controller/adapters/functional_run_wrappers.py` is the Python side and
//! describes the values.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use workflow_platform::process::Interrupts;

use super::contract::{dict, list};
use super::functional::{
    answered, field, items, number, optional, raw, shown_flows, string, strings, Answer,
};
use super::{build, host, text, Args, BadRequest, Op, Outcome};
use crate::functional_review as fr;
use crate::gitrepo::subprocess::Environment;
use crate::value::Value;

/// The network of the host in the commands of the cases, which are the same everywhere.
pub(super) const NETWORK: &str = "net:[1]";

pub(super) const OPS: &[(&str, Op)] = &[("functional.run", calls)];

/// A path: a text, or `{"hex": BYTES}`.
pub(super) fn path(value: &Value) -> Result<PathBuf, BadRequest> {
    Ok(OsString::from_vec(raw(value)?).into())
}

fn paths(value: &Value) -> Result<Vec<PathBuf>, BadRequest> {
    items(value)?.iter().map(path).collect()
}

pub(super) fn names(value: &Value) -> Result<Vec<OsString>, BadRequest> {
    let paths = paths(value)?.into_iter();
    Ok(paths.map(PathBuf::into_os_string).collect())
}

/// A byte that is not UTF-8 shows as `\udcXX`.
pub(super) fn shown(value: impl AsRef<OsStr>) -> Value {
    string(crate::runtime::raw_text(Path::new(value.as_ref())))
}

pub(super) fn all_shown<T: AsRef<OsStr>>(values: &[T]) -> Value {
    Value::List(values.iter().map(shown).collect())
}

pub(super) fn shown_environment(env: &Environment) -> Value {
    Value::List(env.iter().map(|(name, value)| pair(name, value)).collect())
}

/// The whole environment of a script of the scene.
const SHELL_ENVIRONMENT: [(&str, &str); 11] = [
    ("PATH", "/usr/bin:/bin"),
    ("LC_ALL", "C"),
    ("HOME", "/nonexistent"),
    ("GIT_CONFIG_NOSYSTEM", "1"),
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_AUTHOR_NAME", "t"),
    ("GIT_AUTHOR_EMAIL", "t@invalid"),
    ("GIT_AUTHOR_DATE", "1700000000 +0000"),
    ("GIT_COMMITTER_NAME", "t"),
    ("GIT_COMMITTER_EMAIL", "t@invalid"),
    ("GIT_COMMITTER_DATE", "1700000000 +0000"),
];

/// For the Git of a scene, never of the program under test: without these, Git 2.56.1 tidies a repository in the
/// background, and a scene that copies, lists or removes it meets the lock file.
pub(super) const NO_TIDYING: [(&str, &str); 5] = [
    ("GIT_CONFIG_COUNT", "2"),
    ("GIT_CONFIG_KEY_0", "maintenance.auto"),
    ("GIT_CONFIG_VALUE_0", "false"),
    ("GIT_CONFIG_KEY_1", "gc.auto"),
    ("GIT_CONFIG_VALUE_1", "0"),
];

/// Runs a script of the scene.
pub(super) fn shell(script: &str) -> Answer {
    let done = std::process::Command::new("/bin/sh")
        .args(["-c", script])
        .env_clear()
        .envs(SHELL_ENVIRONMENT)
        .envs(NO_TIDYING)
        .output()
        .map_err(|e| BadRequest(e.to_string()))?;
    if !done.status.success() {
        let problem = String::from_utf8_lossy(&done.stderr);
        return Err(BadRequest(format!("the script failed: {problem}")).into());
    }
    Ok(string(String::from_utf8_lossy(&done.stdout)))
}

pub(super) fn optional_path(value: &Value) -> Result<Option<PathBuf>, BadRequest> {
    match value {
        Value::None => Ok(None),
        value => path(value).map(Some),
    }
}

/// What the calls of a scene keep under a name.
#[derive(Default)]
pub(super) struct Kept {
    pub(super) candidates: HashMap<String, fr::Candidate>,
    states: HashMap<String, (fr::Refs, fr::Tree)>,
    sandboxes: HashMap<String, fr::Sandbox>,
    calls: host::Calls,
}

pub(super) fn kept<'a, T>(kept: &'a HashMap<String, T>, name: &Value) -> Result<&'a T, BadRequest> {
    let name = text(name)?;
    let missing = || BadRequest(format!("nothing is kept as {name}"));
    kept.get(name).ok_or_else(missing)
}

fn links(value: &Value) -> Result<fr::Links, BadRequest> {
    match value {
        Value::None => Ok(fr::Links::new()),
        Value::Dict(items) => {
            let link = |(name, to): &(String, Value)| Ok((name.clone(), path(to)?));
            items.iter().map(link).collect()
        }
        other => Err(BadRequest(format!("expected links, not {other:?}"))),
    }
}

fn shown_candidate(candidate: &fr::Candidate) -> Value {
    let entries = candidate.manifest.iter().map(|(name, entry)| {
        Value::List(vec![
            shown(name),
            string(&entry.mode),
            Value::int(entry.size as i64),
            string(&entry.digest),
            string(&entry.blob),
            entry.target.as_ref().map_or(Value::None, shown),
        ])
    });
    dict(vec![
        ("head", string(&candidate.head)),
        ("branch", string(&candidate.branch)),
        ("root_gitignore", string(&candidate.root_gitignore)),
        ("checklist_blob", string(&candidate.checklist_blob)),
        ("manifest", Value::List(entries.collect())),
    ])
}

pub(super) fn shown_tree(tree: &fr::Tree) -> Value {
    let entries = tree.iter().map(|(name, seen)| {
        let mut entry = vec![shown(name)];
        entry.extend(match seen {
            fr::Seen::File {
                executable,
                size,
                digest,
            } => vec![
                string("file"),
                Value::Bool(*executable),
                Value::int(*size as i64),
                string(digest),
            ],
            fr::Seen::Link(target) => vec![string("link"), shown(target)],
            fr::Seen::Special => vec![string("special")],
            fr::Seen::Unreadable(problem) => vec![string("unreadable"), string(problem)],
            fr::Seen::NotADirectory => vec![string("not-a-directory")],
        });
        Value::List(entry)
    });
    Value::List(entries.collect())
}

pub(super) fn shown_refs(refs: &fr::Refs) -> Value {
    let refs = refs.iter();
    Value::List(
        refs.map(|(name, value)| Value::List(vec![shown(name), string(value)]))
            .collect(),
    )
}

pub(super) fn call(name: &str, args: &[Value], keep: &mut Kept, interrupts: &Interrupts) -> Answer {
    let any = |index: usize| args.get(index).unwrap_or(&Value::None);
    let arg = |index: usize| text(any(index));
    let texts = |value: &Value| match value {
        Value::List(_) => list(value),
        _ => Ok(Vec::new()),
    };
    let run = |argv: &[OsString]| fr::run_check(argv, interrupts);
    let host = fr::Host {
        which: &fr::which,
        python: &|| Some("python3".into()),
        run: &run,
    };
    let recorded = texts(field(any(1), "recorded"))?;
    let identity = fr::Identity {
        is_native: None,
        recorded: &recorded,
        record_note: match field(any(1), "record_note") {
            Value::Str(note) => Some(note),
            _ => None,
        },
    };
    Ok(match name {
        "sh" => shell(arg(0)?)?,
        "assert_writes_not_below_denies" => {
            fr::assert_writes_not_below_denies(&fr::Filesystem {
                allow_write: names(any(0))?,
                deny_write: names(any(1))?,
                deny_read: names(any(2))?,
            })?;
            Value::None
        }
        "read_denies" => all_shown(&fr::read_denies(
            &path(any(0))?,
            &path(any(1))?,
            &path(any(2))?,
        )?),
        "tester_settings" => {
            let of = |key: &str| path(field(any(0), key));
            fr::tester_settings(&fr::RunPlaces {
                clone_dir: &of("clone_dir")?,
                output_dir: &of("output_dir")?,
                scratch_dirs: &paths(field(any(0), "scratch_dirs"))?,
                writable_dir: &of("writable_dir")?,
                writable: &list(field(any(0), "writable"))?,
                deny_read: &names(field(any(0), "deny_read"))?,
            })?
        }
        "make_writable_links" => {
            fr::make_writable_links(&path(any(0))?, &path(any(1))?, &list(any(2))?)?;
            Value::None
        }
        "exclude_writable_links" => {
            let git_dir = path(any(1))?;
            fr::exclude_writable_links(&path(any(0))?, git_dir.as_os_str(), &list(any(2))?)?;
            Value::None
        }
        "tester_flags" => all_shown(&fr::tester_flags(&path(any(0))?)),
        "is_native" => {
            let (verified, recorded) = (list(any(1))?, list(any(2))?);
            let verified: Vec<&str> = verified.iter().map(String::as_str).collect();
            let file = path(any(0))?;
            Value::Bool(fr::is_native_executable(
                file.as_os_str(),
                &verified,
                &recorded,
            )?)
        }
        "host_probe" => {
            fr::host_probe(host)?;
            Value::None
        }
        "identity_check" => {
            let claude = optional_path(any(0))?;
            fr::identity_check(claude.as_deref().map(Path::as_os_str), identity)?;
            Value::None
        }
        "static_probe" => {
            let claude = optional_path(any(0))?;
            fr::static_probe(host, claude.as_deref().map(Path::as_os_str), identity)?;
            Value::None
        }
        "result_event_text" => string(fr::result_event_text(any(0))?),
        "tester_message_excerpt" => string(fr::tester_message_excerpt(arg(0)?)),
        "launch_refusal" => optional(fr::launch_refusal(arg(0)?).map(|refusal| refusal.message)),
        "probe_command" => {
            let of = |key: &str| path(field(any(0), key));
            let named = |key: &str| text(field(any(0), key));
            let port = number(field(any(0), "tcp_port"))?;
            let targets = fr::ProbeTargets {
                clone_dir: &of("clone_dir")?,
                output_dir: &of("output_dir")?,
                tracked: named("tracked")?,
                checklist: named("checklist")?,
                writable: named("writable")?,
                stand_in_home: &of("stand_in_home")?,
                socket_path: &of("socket_path")?,
                tcp_port: u16::try_from(port).map_err(|_| BadRequest("a port".to_owned()))?,
                network: NETWORK,
            };
            string(fr::probe_command(&targets, arg(1)?)?)
        }
        "probe_prompt" => string(fr::probe_prompt(arg(0)?)),
        "judge_probe" => strings(&fr::judge_probe(arg(0)?)),
        "constants" => constants(),
        "git_environment" => shown_environment(&fr::git::git_environment()),
        "capture_candidate" => {
            let branch = match any(3) {
                Value::None => None,
                branch => Some(text(branch)?),
            };
            let candidate = fr::capture_candidate(&path(any(1))?, arg(2)?, branch, interrupts)?;
            let shown = shown_candidate(&candidate);
            keep.candidates.insert(arg(0)?.to_owned(), candidate);
            shown
        }
        "read_text" => {
            let candidate = kept(&keep.candidates, any(0))?;
            optional(candidate.read_text(path(any(1))?.as_os_str(), interrupts)?)
        }
        "candidate_flows" => {
            let candidate = kept(&keep.candidates, any(0))?;
            shown_flows(&fr::candidate_flows(candidate, interrupts)?)
        }
        "candidate_setup" => {
            let candidate = kept(&keep.candidates, any(0))?;
            fr::candidate_setup(candidate, interrupts)?.map_or(Value::None, |lines| strings(&lines))
        }
        "walk_differences" => {
            let candidate = kept(&keep.candidates, any(0))?;
            let (clone, git_dir) = (path(any(1))?, path(any(2))?);
            let links = links(any(3))?;
            let found = fr::walk_differences(&clone, candidate, &git_dir, &links, interrupts)?;
            strings(&found)
        }
        "keep_git_dir" => {
            let git_dir = path(any(1))?;
            let state = (fr::refs_of(&git_dir)?, fr::git_dir_state(&git_dir)?);
            keep.states.insert(arg(0)?.to_owned(), state);
            Value::None
        }
        "git_dir_state" => shown_tree(&fr::git_dir_state(&path(any(0))?)?),
        "refs_of" => shown_refs(&fr::refs_of(&path(any(0))?)?),
        "git_dir_differences" => {
            let before = &kept(&keep.states, any(0))?.1;
            strings(&fr::git_dir_differences(
                before,
                &fr::git_dir_state(&path(any(1))?)?,
            ))
        }
        "bound_differences" => {
            let candidate = kept(&keep.candidates, any(0))?;
            let (refs, state) = kept(&keep.states, any(1))?;
            let (clone, check_dir) = (path(any(2))?, path(any(3))?);
            let links = links(any(4))?;
            let before = (refs, state);
            strings(&fr::bound_differences(
                &clone, candidate, &check_dir, &links, before, interrupts,
            )?)
        }
        _ => call_sandbox(name, args, keep, interrupts)?,
    })
}

pub(super) fn pair(name: impl AsRef<OsStr>, value: impl AsRef<OsStr>) -> Value {
    Value::List(vec![shown(name), shown(value)])
}

/// The parts of a sandbox.
fn shown_sandbox(sandbox: &fr::Sandbox) -> Answer {
    let links = sandbox.writable_links();
    let links = links.iter().map(|(name, to)| pair(name, to));
    let refused = sandbox.refused.iter();
    let state = ["HEAD", "config", "index"].map(OsStr::new).into_iter();
    let state = state.filter(|name| sandbox.git_state.contains_key(*name));
    Ok(dict(vec![
        ("base", shown(&sandbox.base)),
        ("writable", strings(&sandbox.writable)),
        ("writable_links", Value::List(links.collect())),
        (
            "refused",
            Value::List(
                refused
                    .map(|item| pair(&item.pattern, &item.reason))
                    .collect(),
            ),
        ),
        ("refs", shown_refs(&sandbox.refs)),
        ("git_state", Value::List(state.map(shown).collect())),
        ("scratch_dirs", all_shown(&sandbox.scratch_dirs())),
        ("read_denies", all_shown(&sandbox.read_denies()?)),
        ("claude_home", shown(sandbox.claude_home())),
        ("settings_path", shown(sandbox.settings_path())),
        ("settings", sandbox.settings()?),
        ("environment", shown_environment(&sandbox.environment())),
    ]))
}

/// The folders to try for the scratch folder; null is the module's own choice.
pub(super) fn tmp_roots(value: &Value) -> Result<Vec<PathBuf>, BadRequest> {
    match value {
        Value::None => Ok(fr::short_tmp_roots()),
        roots => paths(roots),
    }
}

/// The calls about the sandbox and its parts.
fn call_sandbox(name: &str, args: &[Value], keep: &mut Kept, interrupts: &Interrupts) -> Answer {
    let any = |index: usize| args.get(index).unwrap_or(&Value::None);
    let arg = |index: usize| text(any(index));
    Ok(match name {
        "build_sandbox" => {
            let given = any(2);
            let or = |key: &str, other: &str| match field(given, key) {
                Value::None => Ok(PathBuf::from(other)),
                value => path(value),
            };
            let work_item_id = or("work_item_id", "item-1")?;
            let sandbox = fr::build_sandbox(
                kept(&keep.candidates, any(1))?,
                &fr::SandboxPlan {
                    runtime_root: &path(field(given, "runtime_root"))?,
                    job_id: text(field(given, "job_id"))?,
                    work_item_id: work_item_id.to_str().unwrap_or_default(),
                    operator_home: &or("operator_home", "/op/.claude")?,
                    account_file: &or("account_file", "/op/.claude.json")?,
                    interpreter: fr::Interpreter {
                        python: or("python", "/usr/bin/python3")?.as_os_str(),
                        package_parent: &or("package_parent", "/opt/pkg")?,
                    },
                    tmp_roots: &tmp_roots(field(given, "tmp_roots"))?,
                },
                interrupts,
            )?;
            let shown = shown_sandbox(&sandbox)?;
            keep.sandboxes.insert(arg(0)?.to_owned(), sandbox);
            shown
        }
        "sandbox" => shown_sandbox(kept(&keep.sandboxes, any(0))?)?,
        "check_bound" => strings(&kept(&keep.sandboxes, any(0))?.check_bound(interrupts)?),
        "clone_candidate" => {
            let candidate = kept(&keep.candidates, any(0))?;
            fr::clone_candidate(candidate, &path(any(1))?, &path(any(2))?, interrupts)?;
            string("cloned")
        }
        "kept_sandboxes" => all_shown(&fr::kept_sandboxes(&path(any(0))?, arg(1)?)?),
        "sweep_kept" => all_shown(&fr::sweep_kept(&path(any(0))?, arg(1)?)?),
        "remove_sandbox" => {
            fr::remove_sandbox(&path(any(0))?, path(any(1))?.as_os_str())?;
            string("removed")
        }
        "remove_short_tmp" => {
            fr::remove_short_tmp(&path(any(0))?)?;
            string("done")
        }
        "make_short_tmp" => {
            let made = fr::make_short_tmp(&path(any(0))?, arg(1)?, &tmp_roots(any(2))?)?;
            let mode = made.metadata().map_err(|e| BadRequest(e.to_string()))?;
            let mode = mode.permissions().mode();
            Value::List(vec![shown(&made), string(format!("{mode:#o}"))])
        }
        "short_tmp_roots" => all_shown(&fr::short_tmp_roots()),
        "longest_socket_path" => Value::int(fr::longest_socket_path(&path(any(0))?) as i64),
        "launcher_script" => {
            let (python, package_parent) = (path(any(1))?, path(any(2))?);
            let interpreter = fr::Interpreter {
                python: python.as_os_str(),
                package_parent: &package_parent,
            };
            let script = fr::launcher_script(arg(0)?, interpreter, &path(any(3))?)?;
            string(String::from_utf8_lossy(&script))
        }
        "write_launchers" => {
            let (python, package_parent) = (path(any(3))?, path(any(4))?);
            let interpreter = fr::Interpreter {
                python: python.as_os_str(),
                package_parent: &package_parent,
            };
            let (root, rel, logs) = (path(any(0))?, path(any(1))?, path(any(2))?);
            fr::write_launchers(&root, &rel, &logs, interpreter)?;
            string("written")
        }
        "read_fake_calls" => {
            let calls = fr::read_fake_calls(&path(any(0))?)?.into_iter();
            let calls =
                calls.map(|(name, calls)| Value::List(vec![string(name), Value::List(calls)]));
            Value::List(calls.collect())
        }
        "step_applies" => Value::Bool(fr::step_applies(any(0))),
        "host_rerun_text" => string(fr::host_rerun_text(report(any(0)))?),
        "no_block_remedy" => string(fr::no_block_remedy(report(any(0)))),
        "gate_text" => string(gate_text(arg(0)?, any(1))?),
        "host_rerun" => {
            let candidate = kept(&keep.candidates, any(0))?;
            host::host_rerun(candidate, any(1), &keep.calls, interrupts)?
        }
        _ => match build::call(name, args, &keep.calls, interrupts)? {
            Some(answer) => answer,
            None => host::call(name, args, &keep.calls)?,
        },
    })
}

fn report(value: &Value) -> Option<&Value> {
    (*value != Value::None).then_some(value)
}

fn gate_text(code: &str, facts: &Value) -> Answer<String> {
    let fact = |key: &str| match field(facts, key) {
        Value::Str(text) => Some(text.as_str()),
        _ => None,
    };
    let listed = |key: &str| match field(facts, key) {
        Value::List(items) => items.as_slice(),
        _ => &[],
    };
    let flows: Vec<&str> = listed("flows").iter().map(text).collect::<Result<_, _>>()?;
    let refused = listed("refused").iter().map(|item| {
        Ok::<_, BadRequest>(fr::RefusedPattern {
            pattern: text(field(item, "pattern"))?.to_owned(),
            reason: text(field(item, "reason"))?.to_owned(),
        })
    });
    let refused: Vec<_> = refused.collect::<Result<_, _>>()?;
    let rounds = match field(facts, "rounds") {
        Value::None => None,
        rounds => Some(number(rounds)? as u32),
    };
    Ok(fr::gate_text(
        code,
        &fr::StopFacts {
            detail: fact("detail").unwrap_or_default(),
            partial: field(facts, "partial").truthy(),
            head: fact("head"),
            job_id: fact("job_id"),
            sandbox: fact("sandbox"),
            rounds,
            recorded: fact("recorded").unwrap_or_default(),
            flows: &flows,
            refused: &refused,
            host_rerun: report(field(facts, "host_rerun")),
        },
    )?)
}

fn constants() -> Value {
    let pairs = |pairs: &[(&str, &str)]| {
        let shown = pairs.iter().map(|(key, value)| (*key, string(*value)));
        dict(shown.collect())
    };
    dict(vec![
        ("TESTER_TOOLS", strings(&fr::TESTER_TOOLS)),
        ("REQUIRED_PROGRAMS", strings(&fr::REQUIRED_PROGRAMS)),
        ("UNAVAILABLE_MARKER", string(fr::UNAVAILABLE_MARKER)),
        ("JOB_HOME_PRIVATE", strings(&fr::JOB_HOME_PRIVATE)),
        ("VERIFIED_NATIVE_BUILDS", pairs(&fr::VERIFIED_NATIVE_BUILDS)),
        (
            "MAX_TESTER_MESSAGE",
            Value::int(fr::MAX_TESTER_MESSAGE as i64),
        ),
        ("PROBE_EXPECTED", pairs(&fr::PROBE_EXPECTED)),
        ("SYSTEM_PATH", string(fr::SYSTEM_PATH)),
        ("UNAVAILABLE_NO_BINARY", string(fr::UNAVAILABLE_NO_BINARY)),
        (
            "UNAVAILABLE_ROLE_REFUSED",
            string(fr::UNAVAILABLE_ROLE_REFUSED),
        ),
        (
            "UNAVAILABLE_ENFORCEMENT",
            string(fr::UNAVAILABLE_ENFORCEMENT),
        ),
        (
            "UNAVAILABLE_CLONE_MISMATCH",
            string(fr::UNAVAILABLE_CLONE_MISMATCH),
        ),
        ("CHECKLIST_PATH", string(fr::CHECKLIST_PATH)),
        ("MAX_DIFFERENCES", Value::int(fr::MAX_DIFFERENCES as i64)),
        ("FAKE_PROGRAMS", strings(&fr::FAKE_PROGRAMS)),
        (
            "SOCKET_NAME_LENGTH",
            Value::int(fr::SOCKET_NAME_LENGTH as i64),
        ),
        (
            "SOCKET_PATH_LIMIT",
            Value::int(fr::SOCKET_PATH_LIMIT as i64),
        ),
        ("TMP_PREFIX", string(fr::TMP_PREFIX)),
        ("TMP_RECORD", string(fr::TMP_RECORD)),
        ("SANDBOX_AREA", string(fr::SANDBOX_AREA)),
        ("JOB_COMMAND", string(fr::JOB_COMMAND)),
        ("OUTCOME_UNAVAILABLE", string(fr::OUTCOME_UNAVAILABLE)),
        ("OUTCOME_BREACH", string(fr::OUTCOME_BREACH)),
        ("OUTCOME_UNBOUND", string(fr::OUTCOME_UNBOUND)),
        ("OUTCOME_INVALID", string(fr::OUTCOME_INVALID)),
        ("OUTCOME_REFUSED", string(fr::OUTCOME_REFUSED)),
        ("OUTCOME_LIMIT", string(fr::OUTCOME_LIMIT)),
        ("OUTCOME_TIMEOUT", string(fr::OUTCOME_TIMEOUT)),
        ("OUTCOME_ERROR", string(fr::OUTCOME_ERROR)),
        ("OUTCOME_INTERRUPTED", string(fr::OUTCOME_INTERRUPTED)),
        ("OUTCOME_STALE", string(fr::OUTCOME_STALE)),
        ("SETTING_AUTOMATED", string(fr::SETTING_AUTOMATED)),
        ("SETTING_HOST_RERUN", string(fr::SETTING_HOST_RERUN)),
        ("MANUAL_REMEDY", string(fr::MANUAL_REMEDY)),
        ("NO_BLOCK_REASON", string(fr::NO_BLOCK_REASON)),
        ("NO_SETUP_REASON", string(fr::NO_SETUP_REASON)),
    ])
}

fn calls(args: &Args) -> Result<Outcome, BadRequest> {
    let interrupts = Interrupts::never();
    let mut kept = Kept::default();
    let mut answers = Vec::new();
    for request in items(args.required(0, "requests")?)? {
        let [name, args @ ..] = items(request)? else {
            return Err(BadRequest("a call has a name".to_owned()));
        };
        let answer = call(text(name)?, args, &mut kept, &interrupts);
        answers.push(dict(vec![answered(answer)?]));
    }
    Ok(Outcome::Value(Value::List(answers)))
}
