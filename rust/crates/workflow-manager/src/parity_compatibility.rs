//! The parity shim's operations for the repository facts of `compatibility`.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::path_text;
use workflow_pyvalue::value::Value;

use workflow_platform::process::Interrupts;

use crate::compatibility::{self as facts, Command, PlanError, StageDeclarations};
use crate::parity_ops::{Args, BadRequest, Op, Outcome};
use crate::source;

const UNINTERRUPTED: &str = "nothing interrupts the shim";

pub(crate) const OPS: &[(&str, Op)] = &[
    ("compatibility.constants", |_| {
        Ok(Outcome::Value(constants()))
    }),
    ("compatibility.versions", |args| {
        let (a, b) = (args.required(0, "a")?, args.required(1, "b")?);
        let key = |version| {
            let parts = facts::version_key(version)?;
            let ints = parts.iter().map(|p| Value::Int(p.digits().to_owned()));
            Ok::<_, WorkflowError>(Value::List(ints.collect()))
        };
        let all = || {
            Ok::<_, WorkflowError>(Value::List(vec![
                key(a)?,
                key(b)?,
                Value::Bool(facts::lt(a, b)?),
                Value::Bool(facts::le(a, b)?),
            ]))
        };
        Ok(all().map_or_else(exception, Outcome::Value))
    }),
    ("compatibility.recorded_release", |args| {
        let name = args.required(0, "name")?.clone();
        let record = crate::installation::Installation::new(name, Value::None, Value::None);
        let found = facts::recorded_release(Some(&record));
        Ok(Outcome::Value(optional(found.as_deref())))
    }),
    ("compatibility.is_strict_version", |args| {
        let value = args.required(0, "value")?;
        let strict = matches!(value, Value::Str(text) if source::is_strict_version(text));
        Ok(Outcome::Value(Value::Bool(strict)))
    }),
    ("compatibility.command", |args| {
        let family = facts::Family::named(text(args, 0, "family")?);
        let (argv, note) = (words(args, 1)?, text(args, 2, "note")?.to_owned());
        Ok(family.map_or_else(exception, |family| {
            shown(Some(Command { family, argv, note }))
        }))
    }),
    ("compatibility.render_command", |args| {
        Ok(string(&facts::render_command(&words(args, 0)?)))
    }),
    ("compatibility.manager_command", |args| {
        let command = facts::manager_command(
            &words(args, 0)?,
            optional_text(args, 1)?,
            flag(args, 2)?,
            optional_text(args, 3)?,
            &pairs(args, 4)?,
        );
        Ok(shown(command))
    }),
    ("compatibility.rerun_phrase", |args| {
        let phrase = match args.optional(3, "phrase") {
            Some(Value::Str(phrase)) => phrase,
            _ => "run the same command again",
        };
        let (withheld, write) = (flag(args, 0)?, flag(args, 1)?);
        let url = text(args, 2, "page_url")?;
        Ok(string(&facts::rerun_phrase(withheld, write, url, phrase)))
    }),
    ("compatibility.git_command", |args| {
        let (target, rest) = (path(args, 0)?, words(args, 1)?);
        Ok(shown(Some(facts::git_command(
            &target,
            &rest,
            flag(args, 2)?,
        ))))
    }),
    ("compatibility.git_init_command", |args| {
        Ok(shown(Some(facts::git_init_command(&path(args, 0)?))))
    }),
    ("compatibility.slash_command", |args| {
        let command = facts::slash_command(text(args, 0, "name")?, &words(args, 1)?);
        Ok(shown(Some(command)))
    }),
    ("compatibility.artifacts_relpath", |args| {
        let relative = facts::artifacts_relpath(text(args, 0, "work_item_id")?);
        Ok(relative.map_or_else(exception, |relative| string(&relative)))
    }),
    ("compatibility.classify", |args| {
        let paths = words(args, 0)?;
        let Some(stage) = facts::stage(args.required(1, "stage")?) else {
            return Err(BadRequest("stage must be an object".to_owned()));
        };
        let rows = paths.iter().map(|path| {
            Value::List(vec![
                str(path),
                str(facts::classify_plan_stage(path, &stage)),
                str(facts::classify_implementation_stage(path, &stage)),
            ])
        });
        Ok(Outcome::Value(Value::List(rows.collect())))
    }),
    ("compatibility.git_argv", |args| {
        let (repo, rest) = (path(args, 0)?, words(args, 1)?);
        let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
        let argv = facts::git_argv(&repo, &rest);
        let argv = argv.iter().map(|a| str(&path_text(Path::new(a))));
        Ok(Outcome::Value(Value::List(argv.collect())))
    }),
    ("compatibility.git_env", |args| {
        let config = pairs(args, 1)?.into_iter();
        let config: Vec<_> = config
            .map(|(key, value)| (key.into(), value.into()))
            .collect();
        let env = facts::git_env(&path(args, 0)?, &config, flag(args, 2)?);
        let env = env
            .iter()
            .map(|(k, v)| (surrogates(k), str(&surrogates(v))));
        Ok(Outcome::Value(Value::Dict(env.collect())))
    }),
    ("compatibility.run_git", |args| {
        let Value::List(calls) = args.required(0, "calls")? else {
            return Err(BadRequest("calls must be a list".to_owned()));
        };
        let mut results = Vec::new();
        for call in calls {
            let Value::List(call) = call else {
                return Err(BadRequest("a call must be a list".to_owned()));
            };
            let [Value::Str(repo), rest, stdin, Value::Bool(raw)] = call.as_slice() else {
                return Err(BadRequest("a call is [repo, args, stdin, raw]".to_owned()));
            };
            let rest = strings_of(rest)?;
            let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
            let stdin = match stdin {
                Value::Str(text) => Some(text.as_str()),
                _ => None,
            };
            let repo = bytes_path(repo);
            let result = facts::run_git(&repo, &rest, stdin, *raw, &Interrupts::never())
                .expect(UNINTERRUPTED);
            let code = result.returncode.map(|code| Value::int(i64::from(code)));
            results.push(dict([
                ("returncode", code.unwrap_or(Value::None)),
                ("stdout", str(&result.stdout)),
            ]));
        }
        Ok(Outcome::Value(Value::List(results)))
    }),
    ("compatibility.git_path", |args| {
        let flag = text(args, 1, "flag")?;
        let found =
            facts::git_path(&path(args, 0)?, flag, &Interrupts::never()).expect(UNINTERRUPTED);
        Ok(Outcome::Value(optional(
            found.as_deref().map(path_text).as_deref(),
        )))
    }),
    ("compatibility.detect_partial_clone", |args| {
        let partial = facts::detect_partial_clone(&path(args, 0)?, &Interrupts::never())
            .expect(UNINTERRUPTED);
        Ok(Outcome::Value(partial.map_or(Value::None, Value::Bool)))
    }),
    ("compatibility.holds_data", |args| {
        let target = path(args, 0)?;
        let never = Interrupts::never();
        let head = facts::head_held_templates(&target, &never)
            .expect(UNINTERRUPTED)
            .map_or(Value::None, Value::Bool);
        Ok(Outcome::Value(Value::List(vec![
            Value::Bool(facts::holds_data(&target, &never).expect(UNINTERRUPTED)),
            head,
            list(&facts::missing_templates(&target)),
        ])))
    }),
    ("compatibility.read_work_items", |args| {
        let (target, shown_target) = (path(args, 0)?, text(args, 1, "shown")?);
        let options = pairs(args, 2)?;
        Ok(match facts::read_work_items(&target) {
            Ok(flight) => {
                let lines = facts::render_work_in_flight(&flight, shown_target, &options);
                Outcome::Value(dict([
                    ("flight", work_in_flight(&flight)),
                    ("lines", owned_list(&lines)),
                ]))
            }
            Err(error) => exception(error),
        })
    }),
    ("compatibility.read_repository", |args| {
        let found = facts::read_repository(&path(args, 0)?, &Interrupts::never());
        Ok(found.map_or_else(exception, |found| Outcome::Value(repository(&found))))
    }),
    ("compatibility.protected_set", |args| {
        let found = facts::protected_set(&path(args, 0)?, &Interrupts::never());
        Ok(found.map_or_else(plan_failure, |roots| paths(&roots)))
    }),
    ("compatibility.plan_destinations", |args| {
        let cache = optional_text(args, 0)?.map(|c| bytes_path(c).into_os_string());
        let environ = environment(args.required(1, "environ")?)?;
        let (target, versions) = (path(args, 2)?, words(args, 3)?);
        let lookup = |name: &str| environ.iter().find(|(k, _)| k == name).map(|e| e.1.clone());
        let found = facts::plan_destinations(
            cache.as_deref(),
            &lookup,
            &target,
            &versions,
            &Interrupts::never(),
        );
        Ok(found.map_or_else(plan_failure, |found| {
            Outcome::Value(dict([
                ("snapshot_parent", str(&path_text(&found.snapshot_parent))),
                ("cache_root", str(&path_text(&found.cache_root))),
                ("protected", path_list(&found.protected)),
            ]))
        }))
    }),
    ("compatibility.cache_root", |args| {
        let option = optional_text(args, 0)?.map(Path::new);
        let environ = environment(args.required(1, "environ")?)?;
        let lookup = |name: &str| environ.iter().find(|(k, _)| k == name).map(|e| e.1.clone());
        let root = source::cache_root(option, &lookup);
        Ok(root.map_or_else(exception, |root| string(&path_text(&root))))
    }),
];

fn constants() -> Value {
    let int = |n: usize| Value::Int(n.to_string());
    let gates = facts::ALWAYS_HUMAN_GATES.map(|(gate, versions)| {
        let sorted: BTreeSet<&str> = versions.iter().copied().collect();
        (
            gate.to_owned(),
            list(&sorted.into_iter().collect::<Vec<_>>()),
        )
    });
    let sorted = |items: &[&str]| {
        let sorted: BTreeSet<&str> = items.iter().copied().collect();
        list(&sorted.into_iter().collect::<Vec<_>>())
    };
    dict([
        ("GOVERNING_VERSIONS", list(&facts::GOVERNING_VERSIONS)),
        (
            "STATE_SCHEMA_VERSION",
            Value::int(facts::STATE_SCHEMA_VERSION),
        ),
        ("STATE_PATH", str(facts::STATE_PATH)),
        ("CONFIG_PATH", str(facts::CONFIG_PATH)),
        ("GATE_POLICY_PATH", str(facts::GATE_POLICY_PATH)),
        (
            "INSTALLATION_RECORD_PATH",
            str(facts::INSTALLATION_RECORD_PATH),
        ),
        ("CLAIMS_RELDIR", str(facts::CLAIMS_RELDIR)),
        ("PLAN_PHASES", sorted(&facts::PLAN_PHASES)),
        (
            "IMPLEMENTING_OR_LATER_PHASES",
            sorted(&facts::IMPLEMENTING_OR_LATER_PHASES),
        ),
        (
            "NON_ACTIVE_EXEMPT_PHASES",
            sorted(&facts::NON_ACTIVE_EXEMPT_PHASES),
        ),
        (
            "AMBIENT_EXCLUDED_PATHS",
            sorted(&facts::AMBIENT_EXCLUDED_PATHS),
        ),
        ("ALWAYS_HUMAN_GATES", Value::Dict(gates.into())),
        ("RETIRED_DEFAULT_FROM", str(facts::RETIRED_DEFAULT_FROM)),
        (
            "RETIRED_DEFAULT_NEXT_STEP",
            str(facts::RETIRED_DEFAULT_NEXT_STEP),
        ),
        ("NOT_MANAGED_PROBLEM", str(facts::NOT_MANAGED_PROBLEM)),
        ("RETIREMENT_GREP", str(facts::RETIREMENT_GREP)),
        ("ACTIVATION_GREP", str(facts::ACTIVATION_GREP)),
        (
            "GIT_TIMEOUT_SECONDS",
            int(facts::GIT_TIMEOUT_SECONDS as usize),
        ),
        ("IN_FLIGHT_LIMIT", int(facts::IN_FLIGHT_LIMIT)),
        ("PROTECTED", str(facts::PROTECTED)),
        ("EXCLUDED", str(facts::EXCLUDED)),
        ("UNCLASSIFIED", str(facts::UNCLASSIFIED)),
    ])
}

fn repository(found: &facts::RepositoryFacts) -> Value {
    let flag = |value: Option<bool>| value.map_or(Value::None, Value::Bool);
    let version = |value: &Option<String>| optional(value.as_deref());
    let installation = found.installation.as_ref().map(|record| record.to_dict());
    let options = (found.options_for.0)(None);
    let options = options
        .iter()
        .map(|(flag, value)| list(&[flag, value].map(String::as_str)));
    dict([
        ("target", str(&path_text(&found.target))),
        ("managed", Value::Bool(found.managed)),
        ("installation", installation.unwrap_or(Value::None)),
        ("installation_error", version(&found.installation_error)),
        ("config_default", version(&found.config_default)),
        (
            "gate_policy_present",
            Value::Bool(found.gate_policy_present),
        ),
        ("state", found.state.clone().unwrap_or(Value::None)),
        ("active_work_item_id", version(&found.active_work_item_id)),
        (
            "items",
            Value::List(found.items.iter().map(work_item).collect()),
        ),
        ("plan_inputs_dirs", owned_list(&found.plan_inputs_dirs)),
        ("dirty", flag(found.dirty)),
        (
            "worktree_count",
            found
                .worktree_count
                .map_or(Value::None, |n| Value::Int(n.to_string())),
        ),
        ("retirement_trailer", flag(found.retirement_trailer)),
        ("activation_trailer", flag(found.activation_trailer)),
        (
            "amendment_witnesses",
            found
                .amendment_witnesses
                .as_ref()
                .map_or(Value::None, |w| owned_list(w)),
        ),
        ("partial_clone", Value::Bool(found.partial_clone)),
        ("missing_templates", list(&found.missing_templates)),
        ("holds_data", Value::Bool(found.holds_data)),
        ("options_for", Value::List(options.collect())),
        ("problems", owned_list(&found.problems)),
        (
            "inspection_complete",
            Value::Bool(found.inspection_complete()),
        ),
    ])
}

fn work_item(item: &facts::WorkItemFacts) -> Value {
    let stage = |stage: &Option<StageDeclarations>| {
        stage.as_ref().map_or(Value::None, |stage| {
            let set = |set: &BTreeSet<String>| Value::List(set.iter().map(|p| str(p)).collect());
            dict([
                ("protected_paths", set(&stage.protected_paths)),
                ("protected_prefixes", owned_list(&stage.protected_prefixes)),
                ("excluded_paths", set(&stage.excluded_paths)),
                ("excluded_prefixes", owned_list(&stage.excluded_prefixes)),
            ])
        })
    };
    let declarations = item.declarations.as_ref().map_or(Value::None, |found| {
        dict([
            ("plan_stage", stage(&found.plan_stage)),
            ("implementation_stage", stage(&found.implementation_stage)),
        ])
    });
    dict([
        ("id", str(&item.id)),
        ("phase", str(&item.phase)),
        ("governing", str(&item.governing)),
        ("work_item_type", optional(item.work_item_type.as_deref())),
        ("parent", optional(item.parent.as_deref())),
        ("entry", item.entry.clone()),
        ("declarations", declarations),
        ("registry_ids", owned_list(&item.registry_ids)),
        ("active", Value::Bool(item.active())),
        ("legacy", Value::Bool(item.legacy())),
        (
            "implementing_or_later",
            Value::Bool(item.implementing_or_later()),
        ),
    ])
}

fn work_in_flight(flight: &facts::WorkInFlight) -> Value {
    let items = flight.items.iter().map(|item| {
        dict([
            ("id", str(&item.id)),
            ("phase", str(&item.phase)),
            ("work_item_type", optional(item.work_item_type.as_deref())),
            ("governing", str(&item.governing)),
            ("known_phase", Value::Bool(item.known_phase)),
        ])
    });
    dict([
        ("state_read", str(&flight.state_read)),
        ("items", Value::List(items.collect())),
        ("problems", owned_list(&flight.problems)),
        (
            "active_work_item_id",
            optional(flight.active_work_item_id.as_deref()),
        ),
    ])
}

/// `b:` text is latin-1 for the bytes of a path.
pub(crate) fn bytes_path(text: &str) -> PathBuf {
    match text.strip_prefix("b:") {
        Some(bytes) => OsString::from_vec(bytes.chars().map(|c| c as u8).collect()).into(),
        None => text.into(),
    }
}

/// A `str` of the environment, as given.
fn surrogates(text: &OsStr) -> String {
    let mut out = String::new();
    for chunk in text.as_encoded_bytes().utf8_chunks() {
        out.push_str(chunk.valid());
        for byte in chunk.invalid() {
            out.push_str(&format!("\\udc{byte:02x}"));
        }
    }
    out
}

fn environment(value: &Value) -> Result<Vec<(String, OsString)>, BadRequest> {
    let Value::Dict(items) = value else {
        return Err(BadRequest("environ must be an object".to_owned()));
    };
    let entry = |(name, value): &(String, Value)| match value {
        Value::Str(value) => Ok((name.clone(), bytes_path(value).into_os_string())),
        _ => Err(BadRequest("a variable must be a string".to_owned())),
    };
    items.iter().map(entry).collect()
}

fn text<'a>(args: &'a Args, index: usize, name: &str) -> Result<&'a str, BadRequest> {
    match args.required(index, name)? {
        Value::Str(text) => Ok(text),
        _ => Err(BadRequest(format!("{name} must be a string"))),
    }
}

fn optional_text(args: &Args, index: usize) -> Result<Option<&str>, BadRequest> {
    match args.required(index, "text")? {
        Value::Str(text) => Ok(Some(text)),
        Value::None => Ok(None),
        _ => Err(BadRequest(format!(
            "argument {index} must be a string or null"
        ))),
    }
}

fn flag(args: &Args, index: usize) -> Result<bool, BadRequest> {
    match args.required(index, "flag")? {
        Value::Bool(flag) => Ok(*flag),
        _ => Err(BadRequest(format!("argument {index} must be a boolean"))),
    }
}

fn path(args: &Args, index: usize) -> Result<PathBuf, BadRequest> {
    text(args, index, "path").map(bytes_path)
}

fn strings_of(value: &Value) -> Result<Vec<String>, BadRequest> {
    let Value::List(items) = value else {
        return Err(BadRequest("a list of strings".to_owned()));
    };
    let entry = |item: &Value| match item {
        Value::Str(text) => Ok(text.clone()),
        _ => Err(BadRequest("a list of strings".to_owned())),
    };
    items.iter().map(entry).collect()
}

fn words(args: &Args, index: usize) -> Result<Vec<String>, BadRequest> {
    strings_of(args.required(index, "words")?)
}

fn pairs(args: &Args, index: usize) -> Result<Vec<(String, String)>, BadRequest> {
    let Value::List(items) = args.required(index, "pairs")? else {
        return Err(BadRequest("pairs must be a list".to_owned()));
    };
    let pair = |item: &Value| match strings_of(item)?.as_slice() {
        [a, b] => Ok((a.clone(), b.clone())),
        _ => Err(BadRequest("a pair".to_owned())),
    };
    items.iter().map(pair).collect()
}

fn shown(command: Option<Command>) -> Outcome {
    Outcome::Value(command.map_or(Value::None, |command| {
        dict([
            ("family", str(command.family.as_str())),
            ("argv", owned_list(&command.argv)),
            ("note", str(&command.note)),
            ("rendered", str(&command.render())),
        ])
    }))
}

pub(crate) fn str(text: &str) -> Value {
    Value::Str(text.to_owned())
}

pub(crate) fn optional(text: Option<&str>) -> Value {
    text.map_or(Value::None, str)
}

pub(crate) fn list(items: &[&str]) -> Value {
    Value::List(items.iter().map(|item| str(item)).collect())
}

pub(crate) fn owned_list(items: &[String]) -> Value {
    Value::List(items.iter().map(|item| str(item)).collect())
}

fn path_list(roots: &[PathBuf]) -> Value {
    Value::List(roots.iter().map(|p| str(&path_text(p))).collect())
}

fn paths(roots: &[PathBuf]) -> Outcome {
    Outcome::Value(path_list(roots))
}

pub(crate) fn dict<const N: usize>(items: [(&str, Value); N]) -> Value {
    let owned = items
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value));
    Value::Dict(owned.collect())
}

fn string(text: &str) -> Outcome {
    Outcome::Value(str(text))
}

fn exception(error: WorkflowError) -> Outcome {
    Outcome::Exception {
        class: error.class().to_owned(),
        message: error.message().to_owned(),
    }
}

fn plan_failure(error: PlanError) -> Outcome {
    match error {
        PlanError::Containment(error) => Outcome::Refusal {
            class: "ContainmentError".to_owned(),
            message: error.message,
            fields: vec![("kind".to_owned(), str(error.kind))],
        },
        PlanError::Python(error) => exception(error),
    }
}
