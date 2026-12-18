//! The frozen backlog argument grammar and CLI output.

use std::path::{Path, PathBuf};

use crate::backlog::valid_release;
use crate::backlog_commands::{
    cmd_accept, cmd_check, cmd_generate, cmd_next, cmd_preflight_accept, cmd_status, code,
    next_step, BacklogSeams,
};
use crate::backlog_io::Result;
use crate::errors::WorkflowError;
use crate::git::{subprocess_run, Captured, GitEnv, GitError, GitRunner, SubprocessCall, Timeout};
use crate::git_transitions_5g3::{dumps_sorted_default, CliOutcome};
use crate::pyargparse::{Arg, ArgValue, ArgumentParser, FormatEnv, ParseError};
use crate::pyfmt::os::{oserror, py_normalize};
use crate::pyfmt::py_strip;

pub const PROG: &str = "workflow_backlog.py";

pub(crate) fn release_arg(value: &str) -> std::result::Result<(), &'static str> {
    if valid_release(value) {
        Ok(())
    } else {
        Err("`--release` must match [A-Za-z0-9][A-Za-z0-9._+-]{0,39}")
    }
}

pub fn build_parser() -> ArgumentParser {
    build_parser_with_prog(PROG)
}

fn build_parser_with_prog(prog: &str) -> ArgumentParser {
    let mut parser = ArgumentParser::new(prog)
        .description("The structured backlog file (workflow-2.17.0).")
        .usage_error_prefix("error: usage: ");
    parser.add_argument(Arg::new(["--repo-root"]).help(
        "the repository root (default: the working directory's git top level, else the working directory)",
    ));
    parser.add_subparsers("command", true);
    for command in ["status", "next", "check"] {
        parser.add_parser(command);
    }
    parser
        .add_parser("preflight-accept")
        .add_argument(Arg::positional("work_item_id"));
    parser
        .add_parser("accept")
        .add_argument(Arg::positional("work_item_id"))
        .add_argument(Arg::new(["--release"]).validate_string(release_arg));
    parser
        .add_parser("generate")
        .add_argument(Arg::new(["--replace"]).store_true());
    parser
}

pub(crate) fn default_root(git: &dyn GitRunner) -> Result<PathBuf> {
    let result = subprocess_run(
        git,
        &SubprocessCall {
            argv: ["git", "rev-parse", "--show-toplevel"]
                .map(str::to_owned)
                .into(),
            cwd: None,
            env: GitEnv::Inherit,
            input: None,
            text: true,
            check: false,
            timeout: Some(Timeout::Int(30)),
        },
    );
    match result {
        Ok(done) => {
            if let Captured::Text(text) = done.stdout {
                let top = py_strip(&text);
                if done.returncode == 0 && !top.is_empty() {
                    return Ok(py_normalize(Path::new(top)));
                }
            }
        }
        Err(GitError::Spawn(_) | GitError::Timeout { .. }) => {}
        Err(error) => {
            return Err(WorkflowError::builtin(
                error.class_name(),
                error.to_string(),
            ))
        }
    }
    std::env::current_dir().map_err(|error| oserror(&error, None, None))
}

fn raised(error: &WorkflowError) -> CliOutcome {
    let class = error.class();
    let mut last = class.to_owned();
    if !error.message().is_empty() {
        last.push_str(": ");
        last.push_str(error.message());
    }
    CliOutcome {
        stdout: String::new(),
        stderr: format!("Traceback (most recent call last):\n{last}\n"),
        status: 1,
    }
}

pub fn backlog_cli(
    seams: &BacklogSeams<'_>,
    git: &dyn GitRunner,
    argv: &[String],
    env: &FormatEnv,
    colorize: bool,
) -> CliOutcome {
    backlog_cli_with_prog(seams, git, argv, env, colorize, PROG)
}

pub fn backlog_cli_with_prog(
    seams: &BacklogSeams<'_>,
    git: &dyn GitRunner,
    argv: &[String],
    env: &FormatEnv,
    colorize: bool,
    prog: &str,
) -> CliOutcome {
    let args = match build_parser_with_prog(prog)
        .colorize(colorize)
        .parse_args(argv, env)
    {
        Ok(args) => args,
        Err(ParseError::Exit {
            stdout,
            stderr,
            status,
        }) => {
            return CliOutcome {
                stdout,
                stderr,
                status,
            }
        }
        Err(ParseError::Raised(_)) => unreachable!("backlog parser exits"),
    };
    let text = |name| args.get(name).and_then(ArgValue::as_str);
    let root = match text("repo_root").filter(|root| !root.is_empty()) {
        Some(root) => py_normalize(Path::new(root)),
        None => match default_root(git) {
            Ok(root) => root,
            Err(error) => return raised(&error),
        },
    };
    let item = || text("work_item_id").expect("required work_item_id");
    let result = match text("command").expect("required command") {
        "status" => cmd_status(&root),
        "next" => cmd_next(&root),
        "check" => cmd_check(&root),
        "preflight-accept" => cmd_preflight_accept(&root, item()),
        "accept" => cmd_accept(seams, &root, item(), text("release")),
        _ => cmd_generate(
            seams,
            &root,
            args.get("replace") == Some(&ArgValue::Bool(true)),
        ),
    }
    .and_then(|value| dumps_sorted_default(&value));
    match result {
        Ok(line) => CliOutcome {
            stdout: format!("{line}\n"),
            stderr: String::new(),
            status: 0,
        },
        Err(error) if error.class() == "BacklogError" => CliOutcome {
            stdout: String::new(),
            stderr: format!(
                "error: {}: {}\nnext step: {}\n",
                code(&error),
                error.message(),
                next_step(&error)
            ),
            status: if code(&error) == "roadmap_stale" {
                1
            } else {
                2
            },
        },
        Err(error) => raised(&error),
    }
}
