//! The operation of the sandbox of the Codex tester: `codex_sandbox.run`, a list of
//! `[NAME, ARG, ...]`. `rust/parity/components/controller/adapters/codex_sandbox_wrappers.py` is the
//! Python side and describes the values.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use workflow_core::pyfmt::os::path_text;
use workflow_platform::process::Interrupts;

use super::contract::{dict, list};
use super::functional::{answered, field, items, number, raw, string, strings, Answer};
use super::functional_run::{all_shown, path, shell, shown, shown_environment, NETWORK};
use super::review::{edit, optional_path, optional_text};
use super::review_run::{environment, seconds};
use super::{text, Args, BadRequest, Op, Outcome};
use crate::codex_sandbox::{
    self as cs, BuildPlan, Launch, ProbeTargets, Role, SandboxLayout, StandIns, Tester,
    TesterLayout,
};
use crate::functional_review::Interpreter;
use crate::gitrepo::Environment;
use crate::value::Value;

pub(super) const OPS: &[(&str, Op)] = &[("codex_sandbox.run", calls)];

fn paths(value: &Value) -> Result<Vec<PathBuf>, BadRequest> {
    match value {
        Value::None => Ok(Vec::new()),
        value => items(value)?.iter().map(path).collect(),
    }
}

fn launch(value: &Value) -> Result<Launch<'_>, BadRequest> {
    let default = Launch::default();
    Ok(Launch {
        model: optional_text(field(value, "model"))?.unwrap_or(default.model),
        effort: optional_text(field(value, "effort"))?.unwrap_or(default.effort),
    })
}

fn pairs<K: AsRef<str>>(items: impl IntoIterator<Item = (K, Value)>) -> Value {
    let pair = |(key, value): (K, Value)| Value::List(vec![string(key.as_ref()), value]);
    Value::List(items.into_iter().map(pair).collect())
}

fn constants() -> Value {
    let limit = |limit: &cs::Limit| {
        dict(vec![
            ("name", string(limit.name)),
            ("reason", string(limit.reason)),
            ("closed_by", string(limit.closed_by)),
            ("guide", string(limit.guide)),
        ])
    };
    let mut banned = cs::BANNED_FLAGS;
    banned.sort_unstable();
    let expected = cs::PROBE_EXPECTED.map(|(name, want)| (name, string(want)));
    let either = cs::PROBE_INFORMATIONAL.map(|name| (name, strings(&["REFUSED", "WROTE"])));
    let timeout = Value::int(cs::LISTING_TIMEOUT.as_secs() as i64);
    dict(vec![
        ("PROFILE", string(cs::PROFILE)),
        ("SYSTEM_READ_DIRS", strings(&cs::SYSTEM_READ_DIRS)),
        ("LISTING_TIMEOUT", timeout),
        ("BANNED_FLAGS", strings(&banned)),
        ("PROBE_EXPECTED", dict(expected.to_vec())),
        ("PROBE_INFORMATIONAL", dict(either.to_vec())),
        (
            "KNOWN_LIMITS",
            Value::List(cs::KNOWN_LIMITS.iter().map(limit).collect()),
        ),
    ])
}

/// Calls `then` with the interpreter that `given` describes.
pub(super) fn with_stand_ins(given: &Value, then: impl FnOnce(StandIns) -> Answer) -> Answer {
    let python = path(field(given, "python"))?;
    let prefixes = paths(field(given, "prefixes"))?;
    let prefixes: Vec<&Path> = prefixes.iter().map(PathBuf::as_path).collect();
    let package_parent = optional_path(field(given, "package_parent"))?.unwrap_or(".".into());
    then(StandIns {
        interpreter: Interpreter {
            python: python.as_os_str(),
            package_parent: &package_parent,
        },
        prefixes: &prefixes,
    })
}

pub(super) fn shown_command(command: &[OsString]) -> Value {
    Value::List(command.iter().map(|item| shown_text(item)).collect())
}

pub(super) fn readable_roots<R: Role>(given: &Value) -> Answer {
    let layout = SandboxLayout::<R>::new(&path(field(given, "root"))?, text(field(given, "job"))?);
    let system = list(field(given, "system_dirs"))?;
    let system: Vec<&str> = system.iter().map(String::as_str).collect();
    let (binary, extra) = (path(field(given, "binary"))?, paths(field(given, "extra"))?);
    let home = optional_path(field(given, "operator_home"))?;
    with_stand_ins(given, |stand_ins| {
        let home = home.as_deref();
        let roots = cs::readable_roots(&layout, &binary, &stand_ins, &extra, &system, home)?;
        Ok(all_shown(&roots))
    })
}

/// Calls `then` with the plan of a job that `given` describes.
pub(super) fn with_plan(given: &Value, then: impl FnOnce(&BuildPlan) -> Answer) -> Answer {
    let of = |key: &str| path(field(given, key));
    let system = list(field(given, "system_dirs"))?;
    let system: Vec<&str> = system.iter().map(String::as_str).collect();
    let (runtime_root, operator_home) = (of("root")?, of("operator")?);
    let (binary, system_dir) = (of("binary")?, of("system_dir")?);
    let extra = paths(field(given, "extra"))?;
    let inherited = environment(field(given, "inherited"))?;
    let real_home = optional_path(field(given, "real_home"))?;
    let prompt = optional_text(field(given, "prompt"))?;
    let (job_id, tag) = (text(field(given, "job"))?, text(field(given, "tag"))?);
    let launch = launch(field(given, "launch"))?;
    with_stand_ins(given, |stand_ins| {
        then(&BuildPlan {
            runtime_root: &runtime_root,
            job_id: job_id.as_ref(),
            operator_home: &operator_home,
            binary: &binary,
            ownership_tag: tag.as_ref(),
            launch,
            prompt: prompt.map(OsStr::new),
            stand_ins,
            extra_readable: &extra,
            inherited: &inherited,
            real_home: real_home.as_deref(),
            system_dirs: &system,
            system_dir: &system_dir,
        })
    })
}

pub(super) fn build<R: Role>(given: &Value) -> Answer {
    with_plan(given, |plan| {
        let built = cs::build::<R>(plan, &Interrupts::never())?;
        let config: Vec<&str> = built.config_text.split('\n').collect();
        Ok(dict(vec![
            ("base", shown(built.layout.base())),
            ("config", strings(&config)),
            ("roots", all_shown(&built.roots)),
            ("argv", shown_command(&built.argv)),
            ("environment", shown_environment(&built.environment)),
            ("digest", string(built.credential_digest)),
            ("model", string(built.model)),
            ("effort", string(built.effort)),
            ("binary", shown(built.binary)),
        ]))
    })
}

pub(super) fn with_targets(given: &Value, then: impl FnOnce(&ProbeTargets) -> Answer) -> Answer {
    let of = |key: &str| path(field(given, key));
    let port = number(field(given, "tcp_port"))?;
    then(&ProbeTargets {
        clone_dir: &of("clone")?,
        scratch: &of("scratch")?,
        sibling: &of("sibling")?,
        stand_in_home: &of("stand_in_home")?,
        canary_file: &of("canary_file")?,
        canary_env: text(field(given, "canary_env"))?,
        credential: &of("credential")?,
        push_origin: &of("push_origin")?,
        tcp_port: u16::try_from(port).map_err(|_| BadRequest("a port".to_owned()))?,
        socket_path: &of("socket_path")?,
        network: NETWORK,
        tracked: optional_text(field(given, "tracked"))?.unwrap_or("src.txt"),
    })
}

/// A text of the shell, which is no path: only what is not UTF-8 shows in another way.
pub(super) fn shown_text(text: &OsStr) -> Value {
    let chunks = text.as_encoded_bytes().utf8_chunks();
    let chunk = |chunk: std::str::Utf8Chunk| {
        let invalid = chunk.invalid().iter();
        let invalid: String = invalid.map(|byte| format!("\\udc{byte:02x}")).collect();
        chunk.valid().to_owned() + &invalid
    };
    string(chunks.map(chunk).collect::<String>())
}

/// The environment of Codex without its ownership tag.
fn environment_of<R: Role>(layout: &SandboxLayout<R>, binary: &Path) -> Environment {
    let mut env = cs::child_environment(layout, binary, OsStr::new(""), &Environment::new());
    env.remove(OsStr::new(crate::worker::OWNERSHIP_VAR));
    env
}

pub(super) fn of_layout<R: Role>(name: &str, layout: &SandboxLayout<R>, args: &[Value]) -> Answer {
    let any = |index: usize| args.get(index).unwrap_or(&Value::None);
    let arg = |index: usize| text(any(index));
    Ok(match name {
        "layout" => dict(vec![
            ("base", shown(layout.base())),
            ("clone", shown(layout.tree())),
            ("home", shown(layout.home())),
            ("codex_home", shown(layout.codex_home())),
            ("verdict", shown(layout.output())),
            ("bin", shown(layout.bin())),
            ("scratch", shown(layout.scratch())),
            ("scratch_tmp", shown(layout.scratch_tmp())),
            ("fake_logs", shown(layout.fake_logs())),
            ("rel", shown(layout.rel(&["a", "b"]))),
        ]),
        "check_roots" => {
            let home = optional_path(any(1))?;
            cs::check_roots(layout, &paths(any(0))?, home.as_deref())?;
            Value::None
        }
        "profile_toml" => string(cs::profile_toml(layout, &paths(any(0))?)?),
        "config_toml" => string(cs::config_toml(layout, &paths(any(0))?)?),
        "check_home" => {
            cs::check_home(layout, arg(0)?)?;
            Value::None
        }
        "child_environment" => {
            let (binary, tag, inherited) = (path(any(0))?, arg(1)?, environment(any(2))?);
            let env = cs::child_environment(layout, &binary, tag.as_ref(), &inherited);
            shown_environment(&env)
        }
        "command_environment" => {
            let env = cs::command_environment(layout).into_iter();
            pairs(env.map(|(name, value)| (name, shown_text(&value))))
        }
        "shell_policy_overrides" => strings(&cs::shell_policy_overrides(layout)?),
        "required_overrides" => strings(&cs::required_overrides(layout, &launch(any(0))?)?),
        "argv" | "compose_argv" => {
            let (binary, launch) = (path(any(0))?, launch(any(1))?);
            shown_command(&if name == "argv" {
                let prompt = optional_path(any(2))?;
                let prompt = prompt.as_ref().map(|prompt| prompt.as_os_str());
                cs::argv(layout, &binary, &launch, prompt)?
            } else {
                cs::compose_argv(layout, &binary, &launch)?
            })
        }
        "check_argv" | "check_compose_argv" => {
            let (own, wanted) = (launch(any(0))?, launch(any(2))?);
            let binary = Path::new("/x/codex");
            let mut command = match name {
                "check_argv" => cs::argv(layout, binary, &own, None)?,
                _ => cs::compose_argv(layout, binary, &own)?,
            };
            for one in items(any(1))? {
                edit(&mut command, items(one)?)?;
            }
            match name {
                "check_argv" => cs::check_argv(&command, layout, &wanted)?,
                _ => cs::check_compose_argv(&command, layout, &wanted)?,
            }
            Value::None
        }
        "sandbox_probe_argv" => {
            let command = path(any(1))?;
            let argv = cs::sandbox_probe_argv(layout, &path(any(0))?, command.as_os_str());
            shown_command(&argv?)
        }
        "effective_policy" => {
            let roots = paths(any(0))?;
            pairs(cs::effective_policy(layout, &roots, &launch(any(1))?)?)
        }
        "check_effective" => {
            cs::check_effective(any(2), layout, &paths(any(0))?, &launch(any(1))?)?;
            Value::None
        }
        "check_launch" => {
            let binary = path(any(1))?;
            let env = environment_of(layout, &binary);
            let interrupts = Interrupts::never();
            let run = cs::listing_run(&interrupts);
            let (system_dir, timeout) = (path(any(2))?, seconds(any(3))?);
            cs::check_launch(layout, arg(0)?, &binary, &env, &system_dir, &run, timeout)?;
            Value::None
        }
        "check_composed" => {
            let binary = path(any(2))?;
            let env = environment_of(layout, &binary);
            let interrupts = Interrupts::never();
            let run = cs::composing_run(&interrupts);
            cs::check_composed(
                layout,
                arg(0)?,
                &paths(any(1))?,
                &binary,
                &env,
                &launch(any(3))?,
                &run,
                seconds(any(4))?,
            )?;
            Value::None
        }
        other => return Err(BadRequest(format!("no call {other}")).into()),
    })
}

fn call(name: &str, args: &[Value]) -> Answer {
    let any = |index: usize| args.get(index).unwrap_or(&Value::None);
    let arg = |index: usize| text(any(index));
    Ok(match name {
        "sh" => shell(arg(0)?)?,
        "constants" => constants(),
        "string" => string(cs::toml_string(path(any(0))?.as_os_str())?),
        "quote" => string(cs::quoted_path(&path(any(0))?)?),
        "forms" => {
            let mut forms = cs::forms(&path(any(0))?)?;
            forms.sort_by_key(|form| path_text(form));
            all_shown(&forms)
        }
        "contains" => Value::Bool(cs::contains(&path(any(0))?, &path(any(1))?)),
        "package_root" => shown(cs::package_root(&path(any(0))?)),
        "codex_install_roots" => all_shown(&cs::codex_install_roots(&path(any(0))?)?),
        "readable_roots" => readable_roots::<Tester>(any(0))?,
        "build" => build::<Tester>(any(0))?,
        "probe_command" => {
            let marker = arg(1)?;
            with_targets(any(0), |targets| {
                Ok(shown_text(&cs::probe_command(targets, marker)))
            })?
        }
        "probe_prompt" => shown_text(&cs::probe_prompt(path(any(0))?.as_os_str())),
        "judge" => strings(&cs::judge(&String::from_utf8_lossy(&raw(any(0))?))),
        "set_leaves" => {
            let mut leaves: Vec<_> = cs::set_leaves(any(0), arg(1)?).into_iter().collect();
            leaves.sort_by(|a, b| a.0.cmp(&b.0));
            pairs(leaves)
        }
        "origin_of" => match any(0) {
            Value::Dict(origins) => cs::origin_of(origins, arg(1)?).clone(),
            _ => return Err(BadRequest("the origins are an object".to_owned()).into()),
        },
        _ => {
            let [root, job] = items(any(0))? else {
                return Err(BadRequest("a layout has two parts".to_owned()).into());
            };
            let layout = TesterLayout::new(&path(root)?, path(job)?);
            of_layout(name, &layout, args.get(1..).unwrap_or_default())?
        }
    })
}

fn calls(args: &Args) -> Result<Outcome, BadRequest> {
    let mut answers = Vec::new();
    for request in items(args.required(0, "requests")?)? {
        let [name, args @ ..] = items(request)? else {
            return Err(BadRequest("a call has a name".to_owned()));
        };
        answers.push(dict(vec![answered(call(text(name)?, args))?]));
    }
    Ok(Outcome::Value(Value::List(answers)))
}
