//! The first argument: which subcommand runs, and the `prog` of `workflow state`.
//!
//! The grammar of A2-INV section 1.1 puts the global options (`--repo-root`, `--now`) before a step
//! noun, and the pass-through words (`protocol`, `state`) take their own legacy argv after the
//! word, unchanged (A2-INV 1.4). Slice A2a added the step nouns: the arguments are a step call
//! when, past any leading global options taken as pairs, the next word is a step noun
//! (`workflow_core::step_cli::NOUNS`); the step's own parser then reads them all and answers in
//! JSON. Everything else keeps A1's dispatch: only `--version` and `-h`/`--help` may come first,
//! each alone, and a global option before anything but a step noun is a usage error. Slice FG3
//! added the pass-through word `fingerprint`. Help and choices list all dispatched words.

use std::ffi::{OsStr, OsString};

/// The status of a usage error (argparse's, and the grammar's `invalid_request`).
pub(crate) const USAGE_STATUS: i32 = 2;

type Dispatch = fn(Vec<OsString>) -> Command;

/// The words that are not step nouns, in display order: the word, its line in the help and the
/// command it selects.
const WORDS: &[(&str, &str, Dispatch)] = &[
    (
        "protocol",
        "scripts/workflow_protocol.py's command line",
        Command::Protocol,
    ),
    (
        "state",
        "scripts/workflow_state.py's command line",
        Command::State,
    ),
    (
        "fingerprint",
        "scripts/workflow_fingerprint.py's command line",
        Command::Fingerprint,
    ),
    (
        "backlog",
        "scripts/workflow_backlog.py's command line",
        Command::Backlog,
    ),
    (
        "retention",
        "scripts/workflow_retention.py's command line",
        Command::Retention,
    ),
    (
        "prepare-review",
        "scripts/prepare-ai-review.sh's command line",
        Command::PrepareReview,
    ),
    (
        "generator",
        "one helper of the review bundle generator",
        Command::Generator,
    ),
];

fn words() -> impl Iterator<Item = &'static str> {
    WORDS
        .iter()
        .map(|(word, _, _)| *word)
        .chain(workflow_core::step_cli::NOUNS)
}

fn usage() -> String {
    format!(
        "usage: workflow [-h] [--version] {{{}}} ...\n",
        words().collect::<Vec<_>>().join(",")
    )
}

pub(crate) fn choices() -> String {
    words()
        .map(|word| format!("'{word}'"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// What the first argument selects.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Command {
    /// No argument, or `--version` alone.
    Version,
    /// `-h` or `--help` alone.
    Help,
    /// A usage error: the message after `workflow: error: `.
    Usage(String),
    /// `protocol`, with the arguments after it.
    Protocol(Vec<OsString>),
    /// `state`, with the arguments after it.
    State(Vec<OsString>),
    /// `fingerprint`, with the arguments after it (slice FG3).
    Fingerprint(Vec<OsString>),
    /// Review bundle generation (slice G2).
    PrepareReview(Vec<OsString>),
    /// `backlog`, with the arguments after it (slice BK2).
    Backlog(Vec<OsString>),
    Retention(Vec<OsString>),
    /// Standalone generator helpers (slice G1).
    Generator(Vec<OsString>),
    /// A step call (`[--repo-root P] [--now T] <noun> <verb> ...`), every argument.
    Step(Vec<OsString>),
}

/// True when the arguments are a step call: past the leading global options, taken as pairs,
/// the next word is a step noun.
fn is_step_call(args: &[OsString]) -> bool {
    let mut i = 0;
    while i < args.len()
        && args[i]
            .to_str()
            .is_some_and(|a| workflow_core::step_cli::GLOBALS.contains(&a))
    {
        i += 2;
    }
    args.get(i)
        .and_then(|w| w.to_str())
        .is_some_and(workflow_core::step_cli::is_step_noun)
}

/// Select the subcommand from the arguments after `argv[0]`.
pub(crate) fn parse(args: Vec<OsString>) -> Command {
    if is_step_call(&args) {
        return Command::Step(args);
    }
    let mut it = args.into_iter();
    let Some(first) = it.next() else {
        return Command::Version;
    };
    let rest: Vec<OsString> = it.collect();
    if let Some((_, _, command)) = WORDS.iter().find(|(word, _, _)| first == *word) {
        return command(rest);
    }
    match first.to_str() {
        Some(flag @ ("--version" | "-h" | "--help")) => {
            if let Some(extra) = rest.first() {
                Command::Usage(format!("{flag} takes no arguments (got {extra:?})"))
            } else if flag == "--version" {
                Command::Version
            } else {
                Command::Help
            }
        }
        Some(word) if word.starts_with('-') => {
            Command::Usage(format!("unrecognized option {:?}", first.as_os_str()))
        }
        _ => Command::Usage(format!(
            "unknown subcommand {:?} (choose from {})",
            first.as_os_str(),
            choices()
        )),
    }
}

/// The usage and the error line of a usage error (argparse's layout).
pub(crate) fn usage_error(message: &str) -> String {
    format!("{}workflow: error: {message}\n", usage())
}

/// The help, on stdout.
pub(crate) fn help() -> String {
    let mut commands = String::new();
    for (word, about, _) in WORDS {
        commands.push_str(&format!("  {word:<16}{about}\n"));
    }
    let steps: Vec<_> = workflow_core::step_cli::NOUNS
        .chunks(7)
        .map(|nouns| nouns.join(", "))
        .collect();
    let steps = steps.join(",\n  ");
    format!(
        "{}\nThe Workflow's command line.\n\nsubcommands:\n{commands}\nsteps ([--repo-root PATH] [--now ISO8601] <noun> <verb> [--option value ...]):\n  {steps}\n\noptions:\n  -h, --help  show this help message and exit\n  --version   print the version line and exit\n",
        usage()
    )
}

/// The `prog` of `workflow state` (owner decision Q-O3 = A, "prog follows the invocation").
///
/// When the last component of `argv[0]` ends in `.py`, the binary was started by a Python launcher
/// (`scripts/workflow_state.py` execs it with its own `sys.argv[0]` as `argv[0]`, then `state`,
/// then its own arguments), and `prog` is that component: Python's
/// `os.path.basename(sys.argv[0])`, so usage and errors are byte-identical to the script's.
/// Otherwise (`workflow`, a renamed binary, a last component that is not UTF-8, no `argv[0]`)
/// the binary was called directly and `prog` is `workflow state`.
///
/// `argv[0]` is split on its bytes and only the last component is decoded: a launcher under a
/// directory whose name is not UTF-8 still prints `workflow_state.py`, as Python does.
pub(crate) fn state_prog(argv0: Option<&OsStr>) -> String {
    prog_for(argv0, "state")
}

/// The `prog` of the pass-through word `word` (`state`, `fingerprint`): the last component of
/// `argv[0]` when it ends in `.py` (a Python launcher), else `workflow <word>`, as
/// [`state_prog`] documents.
pub(crate) fn prog_for(argv0: Option<&OsStr>, word: &str) -> String {
    let base = argv0.and_then(|a| {
        let bytes = a.as_encoded_bytes();
        let last = bytes
            .rsplit(|b| *b == b'/' || (cfg!(windows) && *b == b'\\'))
            .next()
            .unwrap_or(bytes);
        std::str::from_utf8(last).ok()
    });
    match base {
        Some(name) if name.ends_with(".py") => name.to_owned(),
        _ => format!("workflow {word}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(v: &[&str]) -> Vec<OsString> {
        v.iter().map(OsString::from).collect()
    }

    #[test]
    fn listed_words_dispatch_and_all_step_nouns_are_listed() {
        let listed: Vec<_> = words().collect();
        for word in &listed {
            assert!(!matches!(parse(os(&[word])), Command::Usage(_)), "{word}");
            assert!(help().contains(word));
            assert!(choices().contains(&format!("'{word}'")));
        }
        for noun in workflow_core::step_cli::NOUNS {
            assert!(listed.contains(&noun));
        }
        assert_eq!(
            listed.len(),
            WORDS.len() + workflow_core::step_cli::NOUNS.len()
        );
    }

    #[test]
    fn the_first_word_selects() {
        assert_eq!(parse(os(&[])), Command::Version);
        assert_eq!(parse(os(&["--version"])), Command::Version);
        assert_eq!(parse(os(&["-h"])), Command::Help);
        assert_eq!(parse(os(&["--help"])), Command::Help);
        assert_eq!(
            parse(os(&["protocol", "describe", "--x"])),
            Command::Protocol(os(&["describe", "--x"]))
        );
        assert_eq!(parse(os(&["state"])), Command::State(vec![]));
        assert_eq!(
            parse(os(&["state", "protocol"])),
            Command::State(os(&["protocol"]))
        );
        assert_eq!(
            parse(os(&["fingerprint", "--stage", "plan"])),
            Command::Fingerprint(os(&["--stage", "plan"]))
        );
        assert_eq!(parse(os(&["fingerprint"])), Command::Fingerprint(vec![]));
        assert_eq!(
            parse(os(&["--repo-root", ".", "fingerprint"])),
            Command::Usage("unrecognized option \"--repo-root\"".into())
        );
        assert_eq!(
            parse(os(&["Fingerprint"])),
            Command::Usage(format!(
                "unknown subcommand \"Fingerprint\" (choose from {})",
                choices()
            ))
        );
    }

    #[test]
    fn the_fingerprint_prog_follows_argv0() {
        let p = |a: Option<&str>| prog_for(a.map(OsStr::new), "fingerprint");
        assert_eq!(
            p(Some("/r/scripts/workflow_fingerprint.py")),
            "workflow_fingerprint.py"
        );
        assert_eq!(p(Some("/usr/bin/workflow")), "workflow fingerprint");
        assert_eq!(p(None), "workflow fingerprint");
    }

    #[test]
    fn everything_else_is_a_usage_error() {
        let usage = |v: &[&str]| match parse(os(v)) {
            Command::Usage(m) => m,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            usage(&["State"]),
            "unknown subcommand \"State\" (choose from 'protocol', 'state', 'fingerprint', 'backlog', 'retention', 'prepare-review', 'generator', 'plan', 'review', 'bundle', 'gate', 'amendment', 'checkpoint', 'impl', 'functional', 'remediation', 'accept', 'pr', 'policy', 'legacy', 'archive')"
        );
        assert_eq!(
            usage(&[""]),
            format!("unknown subcommand \"\" (choose from {})", choices())
        );
        assert_eq!(
            usage(&["--repo-root", "x", "protocol"]),
            "unrecognized option \"--repo-root\""
        );
        assert_eq!(usage(&["-"]), "unrecognized option \"-\"");
        assert_eq!(usage(&["--now", "x"]), "unrecognized option \"--now\"");
        assert_eq!(
            usage(&["--now", "x", "bogus"]),
            "unrecognized option \"--now\""
        );
        assert_eq!(
            usage(&["--version", "x"]),
            "--version takes no arguments (got \"x\")"
        );
        assert_eq!(
            usage(&["-h", "state"]),
            "-h takes no arguments (got \"state\")"
        );
    }

    #[test]
    fn a_step_noun_past_the_global_options_is_a_step_call() {
        for v in [
            &["gate", "check"][..],
            &["plan"],
            &["--repo-root", "r", "bundle", "x"],
            &["--now", "t", "--repo-root", "r", "policy"],
            &["--repo-root", "--now", "gate"],
        ] {
            assert_eq!(parse(os(v)), Command::Step(os(v)), "{v:?}");
        }
        assert_eq!(
            parse(os(&["--repo-root", ".", "protocol", "describe"])),
            Command::Usage("unrecognized option \"--repo-root\"".into())
        );
        assert_eq!(
            parse(os(&["--repo-root", "gate"])),
            Command::Usage("unrecognized option \"--repo-root\"".into())
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_word_that_is_not_utf8_is_an_unknown_subcommand() {
        use std::os::unix::ffi::OsStringExt;
        let word = OsString::from_vec(b"st\xffte".to_vec());
        assert_eq!(
            parse(vec![word]),
            Command::Usage(format!(
                "unknown subcommand \"st\\xFFte\" (choose from {})",
                choices()
            ))
        );
    }

    #[test]
    fn prog_follows_argv0() {
        let p = |a: Option<&str>| state_prog(a.map(OsStr::new));
        assert_eq!(p(Some("/r/scripts/workflow_state.py")), "workflow_state.py");
        assert_eq!(p(Some("workflow_state.py")), "workflow_state.py");
        assert_eq!(p(Some("scripts/other.py")), "other.py");
        assert_eq!(p(Some("/usr/bin/workflow")), "workflow state");
        assert_eq!(p(Some("workflow")), "workflow state");
        assert_eq!(p(Some("/r/x.py/")), "workflow state");
        assert_eq!(p(Some("")), "workflow state");
        assert_eq!(p(None), "workflow state");
    }

    #[cfg(unix)]
    #[test]
    fn an_argv0_that_is_not_utf8_is_a_direct_call() {
        use std::os::unix::ffi::OsStrExt;
        assert_eq!(
            state_prog(Some(OsStr::from_bytes(b"w\xff.py"))),
            "workflow state"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_launcher_under_a_directory_that_is_not_utf8_keeps_its_prog() {
        use std::os::unix::ffi::OsStrExt;
        assert_eq!(
            state_prog(Some(OsStr::from_bytes(
                b"/x/caf\xe9/scripts/workflow_state.py"
            ))),
            "workflow_state.py"
        );
        assert_eq!(
            state_prog(Some(OsStr::from_bytes(b"/x/caf\xe9/workflow"))),
            "workflow state"
        );
    }
}
