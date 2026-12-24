//! What a program with commands needs of `workflow_core::pyargparse`, each as CPython 3.14 does
//! it. The wider comparison with CPython is `pyargparse_probes.rs`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use workflow_core::pyargparse::{Arg, ArgValue, ArgumentParser, FormatEnv, ParseError};

fn words(line: &str) -> Vec<String> {
    line.split_whitespace().map(str::to_owned).collect()
}

fn parser() -> ArgumentParser {
    let mut p = ArgumentParser::new("tool");
    p.add_subparsers("command", true);
    p.set_subparsers_metavar("COMMAND");
    let package = p.add_parser("package");
    package.add_subparsers("action", true);
    package.set_subparsers_metavar("ACTION");
    let build = package.add_parser("build");
    build.add_argument(Arg::positional("folder"));
    let group = build.add_mutually_exclusive_group(true);
    build.add_group_argument(group, Arg::new(["--fast"]).store_true());
    build.add_group_argument(group, Arg::new(["--slow"]).store_true());
    p
}

fn stderr(result: Result<impl std::fmt::Debug, ParseError>) -> String {
    match result {
        Err(ParseError::Exit {
            status: 2, stderr, ..
        }) => stderr,
        other => panic!("not an error: {other:?}"),
    }
}

#[test]
fn a_subcommand_has_subcommands() {
    let env = FormatEnv::default();
    let ns = parser()
        .parse_args(&words("package build x --fast"), &env)
        .unwrap();
    for (name, value) in [("command", "package"), ("action", "build"), ("folder", "x")] {
        assert_eq!(ns.get(name).and_then(ArgValue::as_str), Some(value));
    }
    assert_eq!(
        stderr(parser().parse_args(&words("package"), &env)),
        "usage: tool package [-h] ACTION ...\n\
         tool package: error: the following arguments are required: ACTION\n"
    );
}

#[test]
fn a_subcommand_has_a_required_exclusive_group() {
    let env = FormatEnv::default();
    let usage = "usage: tool package build [-h] (--fast | --slow) folder\n";
    for (line, message) in [
        (
            "package build x",
            "one of the arguments --fast --slow is required",
        ),
        (
            "package build x --fast --slow",
            "argument --slow: not allowed with argument --fast",
        ),
    ] {
        assert_eq!(
            stderr(parser().parse_args(&words(line), &env)),
            format!("{usage}tool package build: error: {message}\n")
        );
    }
}

#[test]
fn a_program_refuses_with_its_own_message_and_next_line() {
    let env = FormatEnv::default();
    let hint = |message: &str| format!("next: about [{message}]\n");
    let own = parser().usage_error("--json needs --retention", &env);
    let parsed = parser().parse_args(&words(""), &env).unwrap_err();
    for (error, message) in [
        (own, "--json needs --retention"),
        (parsed, "the following arguments are required: COMMAND"),
    ] {
        assert_eq!(
            stderr(Err::<(), _>(error.with_hint(hint))),
            format!(
                "usage: tool [-h] COMMAND ...\ntool: error: {message}\nnext: about [{message}]\n"
            )
        );
    }
    let help = parser().parse_args(&words("-h"), &env).unwrap_err();
    assert_eq!(help.clone().with_hint(hint), help);
}

#[test]
fn a_version_is_made_only_when_it_is_read() {
    let env = FormatEnv::default();
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&calls);
    let mut p = ArgumentParser::new("tool");
    p.add_argument(Arg::new(["--version"]).version(move || {
        counted.fetch_add(1, Ordering::SeqCst);
        "tool 1.0\n  and a second line".to_owned()
    }));
    p.add_argument(Arg::new(["--count"]).int());
    p.parse_args(&words("--count 1"), &env).unwrap();
    stderr(p.parse_args(&words("--count x --version"), &env));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        p.parse_args(&words("--bogus --version --count x"), &env),
        Err(ParseError::Exit {
            status: 0,
            stdout: "tool 1.0\n  and a second line\n".to_owned(),
            stderr: String::new(),
        })
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}
