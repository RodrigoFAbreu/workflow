use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fmt::Write;
use std::path::Path;

use serde_json::Value;

use crate::pyargparse::{Arg, ArgValue, ArgumentParser, FormatEnv, ParseError};
use crate::pyfmt::{py_repr_str, py_truthy};

use super::apply::archive_item_with_warning;
use super::{
    build_report, prune_archives, remove_item, ApplyOptions, ReportContext, ReportError,
    ReportOptions, RetentionError, DEFAULT_ARCHIVE_ROOT,
};

const PROG: &str = "workflow_retention.py";
const COMMANDS: [&str; 4] = ["report", "archive", "remove", "prune"];
const MAX_TTL_DAYS: i64 = 3650;
const DESCRIPTION: &str = "The retention report (workflow-2.20.0, `retention-report`, D-Surface, D-Finished, D-Report, D-Output, D-Writes).";
const CHOICES: &str = "{report,archive,remove,prune}";
const COMMAND_HELP: [&str; 4] = [
    "print the retention report (writes nothing)",
    "pack a finished item's review folder (a dry run without --apply)",
    "remove an archived finished item's review folder (a dry run without --apply)",
    "remove archives past the time to live (a dry run without --apply)",
];

fn root_help(env: &FormatEnv, prog: &str) -> String {
    use crate::pyargparse::textwrap::{fill, wrap};

    let width = env.columns() - 2;
    let prefix = format!("usage: {prog}");
    let positional = format!("{CHOICES} ...");
    let full = format!("{prefix} [-h] {positional}");
    let mut out = if full.len() as i64 <= width {
        full
    } else if (prefix.len() as f64) <= 0.75 * width as f64 {
        format!(
            "{prefix} [-h]\n{:indent$}{positional}",
            "",
            indent = prefix.len() + 1
        )
    } else if 7 + 4 + 1 + positional.len() as i64 <= width {
        format!("{prefix}\n       [-h] {positional}")
    } else {
        format!("{prefix}\n       [-h]\n       {positional}")
    };
    write!(
        out,
        "\n\n{}\n\npositional arguments:\n  {CHOICES}\n",
        fill(DESCRIPTION, width, "", "")
    )
    .unwrap();
    let help_position = (width - 20).clamp(4, 24) as usize;
    let help_width = (width - help_position as i64).max(11);
    let action = |out: &mut String, indent: usize, title: &str, description: &str| {
        let lines = wrap(description, help_width, "", "");
        write!(out, "{:indent$}{title}", "").unwrap();
        if indent + title.len() + 2 <= help_position {
            write!(
                out,
                "{:space$}",
                "",
                space = help_position - indent - title.len()
            )
            .unwrap();
        } else {
            write!(out, "\n{:help_position$}", "").unwrap();
        }
        writeln!(out, "{}", lines[0]).unwrap();
        for line in &lines[1..] {
            writeln!(out, "{:help_position$}{line}", "").unwrap();
        }
    };
    for (command, description) in COMMANDS.iter().zip(COMMAND_HELP) {
        action(&mut out, 4, command, description);
    }
    out.push_str("\noptions:\n");
    action(&mut out, 2, "-h, --help", "show this help message and exit");
    out
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct CommandOutput {
    pub status: i32,
    pub stdout: String,
    pub stderr: String,
}

fn usage(message: impl Into<String>) -> RetentionError {
    RetentionError::new(
        "usage",
        message,
        "run `python3 scripts/workflow_retention.py --help`",
    )
}

pub(super) fn ttl_of(text: &str) -> Result<i64, RetentionError> {
    if (1..=5).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit()) {
        let days = text.parse::<i64>().expect("at most five digits");
        if (1..=MAX_TTL_DAYS).contains(&days) {
            return Ok(days);
        }
    }
    Err(RetentionError::new(
        "usage",
        format!(
            "--ttl-days must be an integer from 1 to {MAX_TTL_DAYS}, got {}",
            py_repr_str(text)
        ),
        "pass --ttl-days 30",
    ))
}

fn subcommand_parser(command: &str, colorize: bool, prog: &str) -> ArgumentParser {
    let mut report = ArgumentParser::new(format!("{prog} {command}"))
        .raise_on_error()
        .colorize(colorize);
    if command != "report" {
        let multiple = command == "prune";
        let dest = if multiple {
            "work_item_ids"
        } else {
            "work_item_id"
        };
        report.add_argument(Arg::positional_with(dest, "work_item_id", multiple));
        let help = match command {
            "archive" => "write the archive and its index line",
            "remove" => "verify against the archive, then remove the folder",
            _ => "remove the named archives",
        };
        report.add_argument(Arg::new(["--apply"]).store_true().help(help));
    }
    report.add_argument(
        Arg::new(["--json"])
            .store_true()
            .help("print one JSON object"),
    );
    report.add_argument(Arg::new(["--archive-root"]).default(DEFAULT_ARCHIVE_ROOT));
    if matches!(command, "report" | "prune") {
        report.add_argument(Arg::new(["--ttl-days"]).default("30"));
    }
    report.add_argument(Arg::new(["--repo-root"]));
    report
}

fn refusal(error: RetentionError) -> CommandOutput {
    CommandOutput {
        status: 2,
        stdout: String::new(),
        stderr: format!(
            "error: {}: {}\nnext step: {}\n",
            error.code, error.message, error.next_step
        ),
    }
}

/// The report subcommand, with the script's repository default and a pinned or live clock.
pub fn report_command(
    context: &ReportContext<'_>,
    argv: &[String],
    repo_default: &str,
    now: i64,
    env: &FormatEnv,
    colorize: bool,
) -> Result<CommandOutput, ReportError> {
    retention_command(context, argv, repo_default, now, env, colorize, None)
}

/// Parse and dispatch all retention commands. The clock and zstd path can be supplied by callers.
pub fn retention_command(
    context: &ReportContext<'_>,
    argv: &[String],
    repo_default: &str,
    now: i64,
    env: &FormatEnv,
    colorize: bool,
    zstd: Option<&OsStr>,
) -> Result<CommandOutput, ReportError> {
    let repo_default = || Ok(repo_default.to_owned());
    retention_command_with_prog(context, argv, &repo_default, now, env, colorize, zstd, PROG)
}

/// `repo_default` is asked for the repository only when `--repo-root` is not given.
#[allow(clippy::too_many_arguments)]
pub fn retention_command_with_prog(
    context: &ReportContext<'_>,
    argv: &[String],
    repo_default: &dyn Fn() -> Result<String, RetentionError>,
    now: i64,
    env: &FormatEnv,
    colorize: bool,
    zstd: Option<&OsStr>,
    prog: &str,
) -> Result<CommandOutput, ReportError> {
    // The shared argument parser supports raising subcommands. Its root formatter has no
    // subcommand help, so the root's help action is handled before parsing.
    for arg in argv {
        if let Some((flag, value)) = arg.split_once('=') {
            if matches!(flag, "--h" | "--he" | "--hel" | "--help") {
                return Ok(refusal(usage(format!(
                    "argument -h/--help: ignored explicit argument {}",
                    py_repr_str(value)
                ))));
            }
        }
        if matches!(arg.as_str(), "-h" | "--h" | "--he" | "--hel" | "--help") {
            return Ok(CommandOutput {
                stdout: root_help(env, prog),
                ..CommandOutput::default()
            });
        }
        if let Some(value) = arg.strip_prefix("-h").filter(|value| !value.is_empty()) {
            // Only `-h=...` and `-h-...` are refused; any other `-h<rest>` runs help.
            if value.starts_with(['=', '-']) {
                let value = value.strip_prefix('=').unwrap_or(value);
                return Ok(refusal(usage(format!(
                    "argument -h/--help: ignored explicit argument {}",
                    py_repr_str(value)
                ))));
            }
            return Ok(CommandOutput {
                stdout: root_help(env, prog),
                ..CommandOutput::default()
            });
        }
        if arg == "--" || !arg.starts_with('-') || arg == "-" {
            break;
        }
    }
    let mut parser = ArgumentParser::new(prog).add_help(false).raise_on_error();
    parser.add_subparsers("command", false);
    for command in COMMANDS {
        *parser.add_parser(command) = subcommand_parser(command, colorize, prog);
    }
    let parsed = match parser.parse_args(argv, env) {
        Ok(parsed) => parsed,
        Err(ParseError::Raised(message)) => return Ok(refusal(usage(message))),
        Err(ParseError::Exit {
            status,
            stdout,
            stderr,
        }) => {
            return Ok(CommandOutput {
                status,
                stdout,
                stderr,
            })
        }
    };
    let string = |dest| match parsed.get(dest) {
        Some(ArgValue::Str(value)) => Some(value.as_str()),
        _ => None,
    };
    let Some(command) = string("command") else {
        return Ok(refusal(RetentionError::new(
            "usage",
            "a command is required",
            "run `workflow_retention.py report`, `archive`, `remove` or `prune`",
        )));
    };

    let ttl_days = match ttl_of(string("ttl_days").unwrap_or("30")) {
        Ok(days) => days,
        Err(error) => return Ok(refusal(error)),
    };
    let archive_root = Path::new(string("archive_root").unwrap_or(DEFAULT_ARCHIVE_ROOT));
    let repo = match string("repo_root").map_or_else(repo_default, |given| Ok(given.to_owned())) {
        Ok(repo) => repo,
        Err(error) => return Ok(refusal(error)),
    };
    let repo = Path::new(&repo);
    let options = ApplyOptions {
        archive_root,
        now,
        apply: parsed.get("apply") == Some(&ArgValue::Bool(true)),
        zstd,
    };
    let id = string("work_item_id").unwrap_or_default();
    let mut warnings = String::new();
    let result = match command {
        "archive" => {
            archive_item_with_warning(context, repo, id, &options, |warning| warnings = warning)
        }
        "remove" => remove_item(context, repo, id, &options),
        "prune" => {
            let Some(ArgValue::List(ids)) = parsed.get("work_item_ids") else {
                unreachable!("required ids")
            };
            let ids: Vec<_> = ids
                .iter()
                .map(|value| match value {
                    ArgValue::Str(id) => id.clone(),
                    _ => unreachable!("string ids"),
                })
                .collect();
            prune_archives(context, repo, &ids, ttl_days, &options)
        }
        _ => build_report(
            context,
            repo,
            &ReportOptions {
                archive_root,
                ttl_days,
                now,
                review_root: None,
            },
        ),
    };
    let report = match result {
        Ok(report) => report,
        Err(ReportError::Refused(error)) => {
            let mut output = refusal(error);
            output.stderr.insert_str(0, &warnings);
            return Ok(output);
        }
        Err(error) => {
            eprint!("{warnings}");
            return Err(error);
        }
    };
    let stdout = if parsed.get("json") == Some(&ArgValue::Bool(true)) {
        let text = crate::git_transitions_5g3::dumps_sorted_default(&report)
            .map_err(crate::wferr::Error::from)?;
        format!("{text}\n")
    } else {
        match command {
            "archive" => super::render_archive_text(&report),
            "remove" => super::render_remove_text(&report),
            "prune" => super::render_prune_text(&report),
            _ => render_text(&report),
        }
    };
    let stderr = if command == "report" && report["complete"] == false {
        format!("warning: incomplete: {} path(s) could not be read (see read_errors); a missing size or archive may be unreadable, not absent\n",
            array(&report["read_errors"]).len())
    } else {
        String::new()
    };
    Ok(CommandOutput {
        status: 0,
        stdout,
        stderr,
    })
}

pub fn size(count: f64) -> String {
    let mut value = count;
    if value < 1024.0 {
        return format!("{:.0} B", value.trunc() + 0.0);
    }
    for unit in ["KiB", "MiB", "GiB"] {
        value /= 1024.0;
        if value < 1024.0 || unit == "GiB" {
            return format!("{value:.1} {unit}");
        }
    }
    unreachable!("the GiB unit is unconditional")
}

pub(super) fn array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

pub(super) fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

pub(super) fn sized(value: &Value) -> String {
    size(value.as_f64().unwrap_or_default())
}

pub fn render_text(report: &Value) -> String {
    let finished = array(&report["finished"]);
    let kept = array(&report["kept_recent"]);
    let pending = array(&report["not_finished"]);
    let removing = array(&report["removing"]);
    let archives = array(&report["archives"]);
    let elsewhere = |id: &str| {
        archives
            .iter()
            .find(|archive| archive["work_item_id"] == id)
            .map(|archive| text(&archive["item"]))
            .filter(|class| matches!(*class, "foreign" | "unproven"))
    };
    let mut out = format!("Retention report for {} ({})\nArchive directory: {}\nTime to live: {} days; the {} most recent merged items are kept\n\nFinished ({}):\n",
        text(&report["repository"]), text(&report["generated_at"]), text(&report["archive_dir"]),
        report["ttl_days"], report["keep_recent"], finished.len());
    for record in finished {
        let id = text(&record["work_item_id"]);
        let folder = &record["review_folder"];
        let archive = &record["archive"];
        let state = if py_truthy(&archive["present"]) {
            let suffix = if py_truthy(&archive["prunable"]) {
                ", prunable"
            } else {
                ""
            };
            format!(
                "archive {}, {} days old{suffix}",
                sized(&archive["bytes"]),
                archive["age_days"]
            )
        } else if archive["readable"] == false {
            format!("archive {}", elsewhere(id).unwrap_or("unreadable"))
        } else {
            "no archive".into()
        };
        let complete = folder["complete"] != false;
        let shown = if py_truthy(&folder["present"]) {
            let (prefix, suffix) = if complete {
                ("", "")
            } else {
                ("at least ", " (partly unreadable)")
            };
            format!(
                "{prefix}{} in {} files{suffix}",
                sized(&folder["bytes"]),
                folder["files"]
            )
        } else if !complete {
            "review folder unreadable".into()
        } else if removing.iter().any(|entry| entry == id) {
            "review folder in .removing".into()
        } else {
            "no review folder".into()
        };
        writeln!(out, "  {id}: {shown}; {state}").unwrap();
        if py_truthy(&folder["tracked_files"]) {
            writeln!(
                out,
                "    {} tracked file(s) under .ai-review/{id}/",
                folder["tracked_files"]
            )
            .unwrap();
        }
    }
    if finished.is_empty() {
        out.push_str("  none\n");
    }
    if !removing.is_empty() {
        let names = removing.iter().map(text).collect::<Vec<_>>().join(", ");
        writeln!(
            out,
            "\nInterrupted removals ({}): {names}, finish them with `remove <id> --apply`",
            removing.len()
        )
        .unwrap();
    }
    let names = kept
        .iter()
        .map(|record| text(&record["work_item_id"]))
        .collect::<Vec<_>>()
        .join(", ");
    let names = if names.is_empty() { "none" } else { &names };
    writeln!(
        out,
        "\nKept as recent ({}): {names}\n\nNot finished ({}):",
        kept.len(),
        pending.len()
    )
    .unwrap();
    let mut reasons = BTreeMap::new();
    for record in pending {
        *reasons.entry(text(&record["reason"])).or_insert(0_u64) += 1;
    }
    if reasons.is_empty() {
        out.push_str("  none\n");
    }
    for (reason, count) in reasons {
        writeln!(out, "  {reason}: {count}").unwrap();
    }
    let prunable: Vec<_> = archives
        .iter()
        .filter(|archive| py_truthy(&archive["prunable"]))
        .collect();
    writeln!(
        out,
        "\nArchives ({}), prunable ({}):",
        archives.len(),
        prunable.len()
    )
    .unwrap();
    if prunable.is_empty() {
        out.push_str("  none prunable\n");
    }
    for archive in prunable {
        writeln!(
            out,
            "  {}: {}, {} days old, {}",
            text(&archive["name"]),
            sized(&archive["bytes"]),
            archive["age_days"],
            text(&archive["item"])
        )
        .unwrap();
    }
    if let Some(problem) = report["index_problem"].as_str() {
        writeln!(
            out,
            "\nThe index cannot be used, so no archive of a work item is prunable: {problem}"
        )
        .unwrap();
    }
    if !py_truthy(&report["complete"]) {
        let errors = array(&report["read_errors"]);
        writeln!(out, "\nINCOMPLETE: {} path(s) could not be read; the sizes, archives and absences above are not reliable for them:", errors.len()).unwrap();
        for error in errors {
            writeln!(out, "  {}: {}", text(&error["path"]), text(&error["error"])).unwrap();
        }
    }
    out
}
