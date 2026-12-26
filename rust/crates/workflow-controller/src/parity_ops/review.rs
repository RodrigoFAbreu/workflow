//! The operation of what `review` checks before and after a launch of Codex: `review.run`, a list of
//! `[NAME, ARG, ...]`. `rust/parity/components/controller/adapters/review_wrappers.py` is the Python
//! side and describes the values.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_platform::process::Interrupts;

use super::contract::{dict, entries};
use super::functional::{self, field, items, number, optional, raw, string, strings};
use super::functional_run::{all_shown, path, shell, shown, shown_environment};
use super::{text, Args, BadRequest, Op, Outcome};
use crate::functional_review::Snapshot;
use crate::review::{self, EffectivePlan, JobLayout, Kind, Launch, PromptFacts, ReviewError};
use crate::runtime::Raised;
use crate::value::Value;

pub(super) const OPS: &[(&str, Op)] = &[("review.run", calls)];

enum Failure {
    Case(BadRequest),
    Review(ReviewError),
}

impl From<BadRequest> for Failure {
    fn from(error: BadRequest) -> Self {
        Failure::Case(error)
    }
}

impl From<ReviewError> for Failure {
    fn from(error: ReviewError) -> Self {
        Failure::Review(error)
    }
}

impl From<WorkflowError> for Failure {
    fn from(error: WorkflowError) -> Self {
        Failure::Review(error.into())
    }
}

type Answer = Result<Value, Failure>;

pub(super) fn optional_path(value: &Value) -> Result<Option<PathBuf>, BadRequest> {
    match value {
        Value::None => Ok(None),
        value => path(value).map(Some),
    }
}

pub(super) fn optional_text(value: &Value) -> Result<Option<&str>, BadRequest> {
    match value {
        Value::None => Ok(None),
        value => text(value).map(Some),
    }
}

fn index(value: &Value) -> Result<usize, BadRequest> {
    usize::try_from(number(value)?).map_err(|_| BadRequest("an index".to_owned()))
}

fn fields(items: Vec<(String, String)>) -> Value {
    Value::Dict(items.into_iter().map(|(k, v)| (k, string(v))).collect())
}

fn pairs(items: Vec<(String, Value)>) -> Value {
    let pair = |(key, value): (String, Value)| Value::List(vec![string(key), value]);
    Value::List(items.into_iter().map(pair).collect())
}

fn kind_of(value: &Value) -> Result<Kind, BadRequest> {
    let kinds = [Kind::Exec, Kind::Features, Kind::Mcp, Kind::AppServer];
    let name = text(value)?;
    let found = kinds.into_iter().find(|kind| kind.name() == name);
    found.ok_or_else(|| BadRequest(format!("no kind {name}")))
}

/// Calls `then` with the launch that `value` describes.
fn with_launch<T>(
    value: &Value,
    then: impl FnOnce(&Launch) -> Result<T, Failure>,
) -> Result<T, Failure> {
    let of = |key: &str| optional_path(field(value, key));
    let (tree, tmpdir, verdict) = (of("tree")?, of("tmpdir")?, of("verdict")?);
    let default = Launch::default();
    then(&Launch {
        model: optional_text(field(value, "model"))?.unwrap_or(default.model),
        effort: optional_text(field(value, "effort"))?.unwrap_or(default.effort),
        tree: tree.as_deref(),
        tmpdir: tmpdir.as_deref(),
        verdict: verdict.as_deref(),
    })
}

fn with_plan<T>(value: &Value, then: impl FnOnce(&EffectivePlan) -> T) -> Result<T, BadRequest> {
    let codex_home = optional_path(field(value, "codex_home"))?;
    Ok(then(&EffectivePlan {
        model: optional_text(field(value, "model"))?.unwrap_or(review::DEFAULT_MODEL),
        effort: optional_text(field(value, "effort"))?.unwrap_or(review::DEFAULT_EFFORT),
        tree: &path(field(value, "tree"))?,
        tmpdir: &path(field(value, "tmpdir"))?,
        codex_home: codex_home.as_deref(),
    }))
}

fn arguments(value: &Value) -> Result<Vec<OsString>, BadRequest> {
    let argument = |item: &Value| Ok(path(item)?.into_os_string());
    items(value)?.iter().map(argument).collect()
}

pub(super) fn edit(command: &mut Vec<OsString>, edit: &[Value]) -> Result<(), BadRequest> {
    let any = |index: usize| edit.get(index).unwrap_or(&Value::None);
    let place = |command: &[OsString]| {
        let item = text(any(1))?;
        let at = command.iter().position(|argument| argument == item);
        let at = at.ok_or_else(|| BadRequest(format!("no argument {item}")))?;
        let at = i64::try_from(at).map(|at| at + number(any(2)).unwrap_or(0));
        let at = at.ok().and_then(|at| usize::try_from(at).ok());
        at.ok_or_else(|| BadRequest(format!("nothing before {item}")))
    };
    match text(any(0))? {
        "drop" => {
            let at = place(command)?;
            let end = command.len().min(at + index(any(3))?);
            command.drain(at.min(end)..end);
        }
        "set" => {
            let at = place(command)?;
            command[at] = path(any(3))?.into_os_string();
        }
        "insert" => {
            let at = index(any(1))?.min(command.len());
            command.splice(at..at, arguments(any(2))?);
        }
        "append" => command.extend(arguments(any(1))?),
        other => return Err(BadRequest(format!("no edit {other}"))),
    }
    Ok(())
}

fn facts<'a>(value: &'a Value, round: &str) -> Result<PromptFacts<'a>, BadRequest> {
    Ok(PromptFacts {
        bundle_dir: text(field(value, "bundle_dir"))?,
        brief: optional_text(field(value, "brief"))?,
        changes_path: optional_text(field(value, "changes_path"))?,
        round: match field(value, round) {
            Value::None => None,
            round => Some(number(round)?),
        },
    })
}

fn shown_snapshot(snapshot: &Snapshot) -> Value {
    let file = |(name, state): (&String, &Option<_>)| {
        let state = state.as_ref();
        let state = state.map(|state: &crate::functional_review::FileState| {
            Value::List(vec![
                Value::int(state.size as i64),
                optional(state.digest.as_ref()),
            ])
        });
        (name.clone(), state.unwrap_or(Value::None))
    };
    dict(vec![
        ("head", string(&snapshot.head)),
        ("status", string(&snapshot.status)),
        ("refs", string(&snapshot.refs)),
        (
            "files",
            Value::Dict(snapshot.files.iter().map(file).collect()),
        ),
        ("state_identity", optional(snapshot.state_identity.as_ref())),
        ("config", Value::Bool(snapshot.config.is_some())),
        ("feedback", optional(snapshot.feedback.as_ref())),
    ])
}

fn constants() -> Value {
    let kinds = [Kind::Exec, Kind::Features, Kind::Mcp, Kind::AppServer];
    let kinds = kinds.map(|kind| (kind.name(), strings(kind.flags())));
    let sources = review::CONFIG_SOURCES
        .map(|(name, disposition)| (name, string(format!("{disposition:?}").to_lowercase())));
    let others = review::NON_LAYER_SOURCES.map(|(name, control)| (name, string(control)));
    let approved = review::MANAGED_APPROVED_LEAVES.map(|(name, value)| (name, string(value)));
    let stages = review::STAGES.iter();
    let stage = |s: &review::Stage| {
        strings(&[
            s.name,
            s.phase,
            s.reviewer_role,
            s.revision_key,
            s.revision_label,
        ])
    };
    let table = review::HEADER_TABLE.map(|(key, label)| strings(&[key, label]));
    let places = [review::CODEX_CREDENTIALS, review::CLAUDE_CREDENTIALS];
    let places = places.map(|p| strings(&[p.home_name, p.file, p.lock]));
    let max = Value::int(review::CHANGES_FILE_MAX_BYTES as i64);
    let roles = stages
        .clone()
        .map(|s| (s.name, string(s.local_role)))
        .collect();
    dict(vec![
        ("PINNED_VERSION", string(review::PINNED_VERSION)),
        ("PRE_STEP_CAPTURED", Value::Bool(review::PRE_STEP_CAPTURED)),
        ("DEFAULT_MODEL", string(review::DEFAULT_MODEL)),
        ("DEFAULT_EFFORT", string(review::DEFAULT_EFFORT)),
        ("SERVICE_TIER", string(review::SERVICE_TIER)),
        ("TOOL_ALLOWLIST", {
            let mut names = review::TOOL_ALLOWLIST;
            names.sort_unstable();
            strings(&names)
        }),
        ("DISABLED_FEATURES", strings(&review::DISABLED_FEATURES)),
        ("HOME_CONFIG_TOML", string(review::HOME_CONFIG_TOML)),
        ("STARTUP_LOADED", strings(&review::STARTUP_LOADED)),
        ("CODEX_STATE_ENTRIES", strings(&review::CODEX_STATE_ENTRIES)),
        (
            "CODEX_STARTUP_SUBENTRIES",
            strings(&review::CODEX_STARTUP_SUBENTRIES),
        ),
        ("_STATE_DB_SUFFIXES", strings(&review::STATE_DB_SUFFIXES)),
        ("SYSTEM_LAYER_FILES", strings(&review::SYSTEM_LAYER_FILES)),
        ("SYSTEM_LAYER_DIR", string(review::SYSTEM_LAYER_DIR)),
        ("CONFIG_SOURCES", dict(sources.to_vec())),
        ("NON_LAYER_SOURCES", dict(others.to_vec())),
        ("MANAGED_APPROVED_LEAVES", dict(approved.to_vec())),
        ("ORIGIN_ALLOWED", strings(&review::ORIGIN_ALLOWED)),
        (
            "FORBIDDEN_EFFECTIVE_KEYS",
            strings(&review::FORBIDDEN_EFFECTIVE_KEYS),
        ),
        ("INSTRUCTION_KEYS", strings(&review::INSTRUCTION_KEYS)),
        ("ENV_ALLOWLIST", strings(&review::ENV_ALLOWLIST)),
        ("SYSTEM_PATH", string(review::SYSTEM_PATH)),
        ("STRIPPED_COPY_PATHS", strings(&review::STRIPPED_COPY_PATHS)),
        (
            "CLAUDE_STRIPPED_COPY_PATHS",
            strings(&review::CLAUDE_STRIPPED_COPY_PATHS),
        ),
        ("CLAUDE_HOME_NAME", string(review::CLAUDE_HOME_NAME)),
        ("COPY_EXCLUDED_NAMES", strings(&review::COPY_EXCLUDED_NAMES)),
        ("KIND_FLAGS", dict(kinds.to_vec())),
        ("STATUSES", strings(&review::STATUSES)),
        ("HEADER_TABLE", Value::List(table.to_vec())),
        ("DEFAULT_BRIEF", string(review::DEFAULT_BRIEF)),
        ("BRIEF_PRECEDENCE", string(review::BRIEF_PRECEDENCE)),
        ("BUNDLE_TEXT_RULE", string(review::BUNDLE_TEXT_RULE)),
        ("VERDICT_FORMAT_RULES", string(review::VERDICT_FORMAT_RULES)),
        ("CHANGES_FILE_MAX_BYTES", max),
        ("CHANGES_FILE_NAME", string(review::CHANGES_FILE_NAME)),
        ("LOCAL_REVIEWER_ROLES", dict(roles)),
        (
            "LOCAL_VERDICT_SECTIONS",
            strings(&review::LOCAL_VERDICT_SECTIONS),
        ),
        ("STAGES", Value::List(stages.map(stage).collect())),
        ("credentials", Value::List(places.to_vec())),
    ])
}

fn call(
    name: &str,
    args: &[Value],
    kept: &mut HashMap<String, Snapshot>,
    interrupts: &Interrupts,
) -> Answer {
    let any = |index: usize| args.get(index).unwrap_or(&Value::None);
    let arg = |index: usize| text(any(index));
    let layout = || Ok::<_, BadRequest>(JobLayout::new(&path(any(0))?, arg(1)?));
    let origins = |value: &Value| match value {
        Value::Dict(items) => Ok(items.clone()),
        _ => Err(BadRequest("the origins are an object".to_owned())),
    };
    Ok(match name {
        "sh" => shell(arg(0)?).map_err(|failure| match failure {
            functional::Failure::Case(error) => Failure::Case(error),
            functional::Failure::Review(error) => Failure::Case(BadRequest(error.to_string())),
        })?,
        "constants" => constants(),
        "parse_manifest" => fields(review::parse_manifest(arg(0)?)),
        "expected_headers" => {
            let stage = review::stage(arg(1)?)?;
            let family = optional_text(any(3))?.unwrap_or("openai");
            let manifest = entries(any(0))?;
            fields(review::expected_headers(&manifest, stage, arg(2)?, family)?)
        }
        "verify_verdict" => {
            let found = review::verify_verdict(arg(0)?, &entries(any(1))?);
            let mismatch = |m: &review::HeaderMismatch| {
                Value::List(vec![
                    string(&m.label),
                    string(&m.expected),
                    strings(&m.found),
                ])
            };
            dict(vec![
                ("status", optional(found.status.as_ref())),
                ("ok", Value::Bool(found.ok())),
                ("note", string(review::mismatch_note(&found))),
                (
                    "mismatches",
                    Value::List(found.mismatches.iter().map(mismatch).collect()),
                ),
            ])
        }
        "section" => optional(review::role_section_body(arg(0)?, arg(1)?)),
        "changes_file_for" => {
            let manifest = entries(any(2))?;
            let found = review::changes_file_for(&path(any(0))?, arg(1)?, &manifest, arg(3)?);
            optional(found)
        }
        "changes_text" => {
            let write = |data: &[u8]| {
                std::fs::create_dir_all("item/current")?;
                std::fs::write("item/CHANGES_SINCE_REVIEW.md", data)
            };
            write(&raw(any(0))?).map_err(|e| BadRequest(e.to_string()))?;
            let root = std::env::current_dir().map_err(|e| BadRequest(e.to_string()))?;
            let manifest = [("review_content_id".to_owned(), arg(1)?.to_owned())];
            let found = review::changes_file_for(&root, "item/current", &manifest, arg(2)?);
            optional(found)
        }
        "build_prompt" => {
            let facts = facts(any(2), "external_round")?;
            let note = optional_text(field(any(2), "note"))?;
            let stage = review::stage(arg(0)?)?;
            string(review::build_prompt(stage, &entries(any(1))?, &facts, note))
        }
        "build_local_prompt" => {
            let facts = facts(any(1), "local_round")?;
            string(review::build_local_prompt(review::stage(arg(0)?)?, &facts))
        }
        "build_copy" => {
            let strip: &[&str] = match any(3) {
                Value::None => &review::STRIPPED_COPY_PATHS,
                _ => &review::CLAUDE_STRIPPED_COPY_PATHS,
            };
            let (worktree, root, job) = (path(any(0))?, path(any(1))?, path(any(2))?);
            let tree = review::build_copy(&worktree, &root, job.as_os_str(), strip, interrupts)?;
            shown(tree)
        }
        "git_env" => shown_environment(&review::git_env(&path(any(0))?)),
        "settle_job_dir" => {
            let keep = matches!(any(2), Value::Bool(true));
            review::settle_job_dir(&path(any(0))?, arg(1)?.as_ref(), keep)?;
            Value::None
        }
        "snapshot" => {
            let options = any(2);
            let feedback = optional_path(field(options, "feedback"))?;
            let exclude = match field(options, "exclude") {
                Value::None => Vec::new(),
                exclude => items(exclude)?.iter().map(path).collect::<Result<_, _>>()?,
            };
            let found = review::snapshot_repository(
                &path(any(1))?,
                feedback.as_deref(),
                optional_text(field(options, "state"))?,
                &exclude,
                interrupts,
            )?;
            let shown = shown_snapshot(&found);
            kept.insert(arg(0)?.to_owned(), found);
            shown
        }
        "compare" => {
            let of = |name: &str| {
                let found = kept.get(name);
                found.ok_or_else(|| BadRequest(format!("nothing is kept as {name}")))
            };
            strings(&review::compare_snapshots(of(arg(0)?)?, of(arg(1)?)?))
        }
        "interpreter_dir" => {
            review::interpreter_dir(&path(any(0))?).map_or(Value::None, |found| shown(&found))
        }
        "resolve_binary" => shown(review::resolve_binary(arg(0)?)?),
        "child_environment" => {
            let inherited = entries(any(4))?.into_iter();
            let inherited = inherited.map(|(k, v)| (k.into(), v.into())).collect();
            let binary = path(any(2))?;
            let env = review::child_environment(&layout()?, &binary, arg(3)?.as_ref(), &inherited);
            shown_environment(&env)
        }
        "argv" => {
            let (kind, binary) = (kind_of(any(0))?, path(any(1))?);
            let prompt = optional_text(any(3))?;
            with_launch(any(2), |launch| {
                Ok(all_shown(&review::argv(kind, &binary, launch, prompt)?))
            })?
        }
        "required_overrides" => with_launch(any(1), |launch| {
            let required = review::required_overrides(kind_of(any(0))?, launch)?;
            Ok(strings(&required))
        })?,
        "check_argv" => {
            let kind = kind_of(any(0))?;
            let mut command = with_launch(any(1), |launch| {
                Ok(review::argv(kind, Path::new("/x/codex"), launch, None)?)
            })?;
            for one in items(any(2))? {
                edit(&mut command, items(one)?)?;
            }
            with_launch(any(3), |launch| {
                Ok(review::check_argv(kind, &command, launch)?)
            })?;
            Value::None
        }
        "build_home" => string(review::build_home(&layout()?, &path(any(2))?)?),
        "check_home" => {
            review::check_home(&layout()?)?;
            Value::None
        }
        "transient" => {
            let evidence = origins(any(2))?;
            let found = review::transient_home_file(&evidence, &layout()?);
            found.map_or(Value::None, |found| shown(&found))
        }
        "copy_back_credentials" => {
            let place = match arg(4)? {
                "codex" => review::CODEX_CREDENTIALS,
                _ => review::CLAUDE_CREDENTIALS,
            };
            let (operator, captured) = (path(any(2))?, sha256_hex(&raw(any(3))?));
            let done = review::copy_back_credentials(&layout()?, &operator, &captured, &place)?;
            string(done.as_str())
        }
        "check_outside_layers" => {
            review::check_outside_layers(&path(any(0))?)?;
            Value::None
        }
        "parse_features" => {
            let features = review::parse_features(arg(0)?).into_iter();
            pairs(
                features
                    .map(|(name, on)| (name.to_owned(), Value::Bool(on)))
                    .collect(),
            )
        }
        "removed_features" => {
            let removed: Vec<&str> = review::removed_features(arg(0)?).into_iter().collect();
            strings(&removed)
        }
        "check_features" => {
            review::check_features(arg(0)?)?;
            Value::None
        }
        "check_mcp_list" => {
            review::check_mcp_list(arg(0)?)?;
            Value::None
        }
        "flatten" => pairs(review::flatten(
            any(0),
            optional_text(any(1))?.unwrap_or_default(),
        )),
        "lookup" => review::lookup(any(0), arg(1)?).clone(),
        "origin" => review::origin(&origins(any(0))?, arg(1)?).clone(),
        "effective_policy" => {
            let policy = with_plan(any(0), review::effective_policy)?;
            pairs(policy.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
        }
        "check_effective" => {
            with_plan(any(1), |plan| review::check_effective(any(0), plan))??;
            Value::None
        }
        "layers" => {
            review::check_layers(items(any(0))?, optional_path(any(1))?.as_deref())?;
            Value::None
        }
        other => return Err(BadRequest(format!("no call {other}")).into()),
    })
}

fn answered(answer: Answer) -> Result<Value, BadRequest> {
    let (kind, value) = match answer {
        Ok(value) => ("ok", value),
        Err(Failure::Case(error)) => return Err(error),
        Err(Failure::Review(ReviewError::Interrupted)) => ("raised", string("KeyboardInterrupt: ")),
        Err(Failure::Review(ReviewError::Raised(Raised::Refusal(error)))) => {
            let shown = dict(vec![
                ("class", string(error.kind.class_name())),
                ("code", string(error.kind.code())),
                ("message", string(error.message)),
                ("evidence", Value::Dict(error.evidence)),
            ]);
            ("refused", shown)
        }
        Err(Failure::Review(ReviewError::Raised(Raised::Exception(error)))) => {
            ("raised", string(format!("{}: {error}", error.class())))
        }
    };
    Ok(dict(vec![(kind, value)]))
}

fn calls(args: &Args) -> Result<Outcome, BadRequest> {
    let interrupts = Interrupts::never();
    let mut kept = HashMap::new();
    let mut answers = Vec::new();
    for request in items(args.required(0, "requests")?)? {
        let [name, args @ ..] = items(request)? else {
            return Err(BadRequest("a call has a name".to_owned()));
        };
        let answer = call(text(name)?, args, &mut kept, &interrupts);
        answers.push(answered(answer)?);
    }
    Ok(Outcome::Value(Value::List(answers)))
}
