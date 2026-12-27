//! `build_parser` of `controller/cli.py`: every command and option, and what each option takes.

use workflow_core::pyargparse::{Arg, ArgumentParser};
use workflow_core::pyfmt::conv::{py_int_from_str, PyInt};
use workflow_core::pyfmt::py_repr_str;

use crate::routing;
use crate::settings::REVIEW_MODES;
use crate::telemetry::{parse_since, GROUPINGS};
use crate::value::Value;

/// `_positive_int`
fn positive_int(text: &str) -> Result<(), String> {
    let value = py_int_from_str(text)
        .map_err(|_| format!("invalid positive integer: {}", py_repr_str(text)))?;
    if value.neg || value.digits == "0" {
        return Err(format!("must be a positive integer, not {}", shown(&value)));
    }
    Ok(())
}

fn shown(value: &PyInt) -> String {
    format!("{}{}", if value.neg { "-" } else { "" }, value.digits)
}

/// An integer from 1 to 100, called `what` when it is none.
fn one_to_hundred(text: &str, what: &str) -> Result<(), String> {
    let value =
        py_int_from_str(text).map_err(|_| format!("invalid {what}: {}", py_repr_str(text)))?;
    match shown(&value).parse::<i64>() {
        Ok(1..=100) => Ok(()),
        _ => Err(format!("must be from 1 to 100, not {}", shown(&value))),
    }
}

fn usage_percent(text: &str) -> Result<(), String> {
    one_to_hundred(text, "percentage")
}

fn review_round_cap(text: &str) -> Result<(), String> {
    one_to_hundred(text, "round cap")
}

fn route_value(text: &str) -> Result<(), String> {
    routing::check_value(&Value::Str(text.to_owned())).map(|_| ())
}

fn since(text: &str) -> Result<(), String> {
    match parse_since(&Value::Str(text.to_owned())) {
        Ok(_) => Ok(()),
        Err(error) => Err(error.message().to_owned()),
    }
}

fn assigned_twice(role: &str) -> String {
    format!("role {} is assigned more than once", py_repr_str(role))
}

fn option(name: &str) -> Arg {
    Arg::new([name])
}

fn flag(name: &str) -> Arg {
    option(name).store_true()
}

fn percent(name: &str) -> Arg {
    option(name).check(usage_percent).int().metavar("PERCENT")
}

fn round_cap(name: &str) -> Arg {
    option(name).check(review_round_cap).int().metavar("N")
}

/// The options that `step` and `run` have in common after their own first ones.
fn add_run_limits(parser: &mut ArgumentParser) {
    parser.add_argument(percent("--usage-cap").help(
        "cap this run's Claude usage at PERCENT of the account window \
         (default: the usage.run_cap_percent setting, none)",
    ));
    parser.add_argument(round_cap("--review-round-cap").help(
        "deprecated: use the local and external caps; retired after 1.17.0. \
         Sets both caps for this command unless its own option is given",
    ));
    parser.add_argument(round_cap("--review-local-round-cap").help(
        "stop a protocol review loop at N local review rounds of a stage for this command \
         (default: the review.local_round_cap setting, 6)",
    ));
    parser.add_argument(round_cap("--review-external-round-cap").help(
        "stop a protocol review loop at N external review rounds of a stage for this command \
         (default: the review.external_round_cap setting, 4)",
    ));
    parser.add_argument(
        option("--review-mode")
            .choices(REVIEW_MODES.iter().copied())
            .metavar("MODE")
            .help(
                "how the external review of a protocol target runs for this command: \
                 auto, cross-model, single-provider or manual \
                 (default: the review.mode setting, auto)",
            ),
    );
}

const FOLLOW_HELP: &str = "render the run's events and worker output on stderr while it runs";

fn add_global_options(
    parser: &mut ArgumentParser,
    version: impl Fn() -> String + Send + Sync + 'static,
) {
    parser.add_argument(
        option("--version")
            .version(version)
            .help("print the Controller version and exit"),
    );
    for name in [
        "--runtime-dir",
        "--work-item",
        "--workflow-manager",
        "--claude-binary",
        "--permission-mode",
    ] {
        parser.add_argument(option(name));
    }
    parser.add_argument(
        option("--timeout").check(positive_int).int().help(
            "seconds a launched worker may run (default: the worker.timeout_seconds setting)",
        ),
    );
    parser.add_argument(
        option("--model")
            .check(route_value)
            .help("model for every launched worker, unless a --role-model overrides it"),
    );
    parser.add_argument(
        option("--effort")
            .check(route_value)
            .help("effort for every launched worker, unless a --role-effort overrides it"),
    );
    parser.add_argument(
        option("--role-model")
            .metavar("ROLE=MODEL")
            .assignments(routing::parse_role_assignment, assigned_twice)
            .help("model for one role's workers (repeatable, once per role)"),
    );
    parser.add_argument(
        option("--role-effort")
            .metavar("ROLE=EFFORT")
            .assignments(routing::parse_role_assignment, assigned_twice)
            .help("effort for one role's workers (repeatable, once per role)"),
    );
    parser.add_argument(
        option("--role-harness")
            .metavar("ROLE=HARNESS")
            .assignments(routing::parse_role_harness, assigned_twice)
            .help(
                "harness for one role's workers (repeatable, once per role); \
                 there is no global --harness",
            ),
    );
    parser.add_argument(option("--routing-config").metavar("PATH").help(
        "JSON routing config: {\"schema_version\": 1, \"default\": {...}, \"roles\": {...}}",
    ));
    parser.add_argument(option("--settings").metavar("PATH").help(
        "the user settings file (default: $WORKFLOW_CONTROLLER_SETTINGS, else \
         $XDG_CONFIG_HOME/workflow-controller/settings.json, else \
         ~/.config/workflow-controller/settings.json)",
    ));
    parser.add_argument(flag("--allow-dirty-source"));
    parser.add_argument(flag("--json"));
}

/// The commands that take a target: `inspect`, `explain`, `step`, `run` and `resume`.
fn add_target_commands(parser: &mut ArgumentParser) {
    let inspect = parser.add_parser("inspect");
    inspect.add_argument(Arg::positional("repo"));

    let explain = parser.add_parser("explain");
    explain.add_argument(Arg::positional("repo"));
    explain.add_argument(
        option("--review-mode")
            .choices(REVIEW_MODES.iter().copied())
            .metavar("MODE")
            .help(
                "show what a step would do at the external review gate under this mode \
                 (default: the review.mode setting, auto)",
            ),
    );

    let step = parser.add_parser("step");
    step.add_argument(Arg::positional("repo"));
    step.add_argument(flag("--follow").help(FOLLOW_HELP));
    add_run_limits(step);

    let run = parser.add_parser("run");
    run.add_argument(Arg::positional("repo"));
    run.add_argument(flag("--follow").help(FOLLOW_HELP));
    run.add_argument(
        option("--max-steps")
            .check(positive_int)
            .int()
            .help("stop after this many steps (default: the run.max_steps setting, 20)"),
    );
    add_run_limits(run);
    run.add_argument(option("--pause-file"));

    let resume = parser.add_parser("resume");
    resume.add_argument(option("--abandon").metavar("JOB_ID").help(
        "mark the pending job file JOB_ID terminal instead of reconciling (the operator \
         disposition for a job file `resume` cannot reconcile)",
    ));
    resume.add_argument(flag("--acknowledge-unverifiable-worker").help(
        "with --abandon only: state that a worker whose liveness cannot be verified here is gone",
    ));
    resume.add_argument(
        option("--drain-timeout")
            .metavar("SECONDS")
            .check(positive_int)
            .int()
            .help(
                "bound this re-attach drain of a worker's owned processes (default: the \
                 worker.drain_detach_seconds setting)",
            ),
    );
    resume.add_argument(Arg::positional("repo"));
}

/// The commands that look at the runtime root: `status`, `milestone-binding` and `follow`.
fn add_state_commands(parser: &mut ArgumentParser) {
    parser.add_parser("status");

    let binding = parser.add_parser("milestone-binding");
    binding.set_summary("acknowledge a milestone binding that is in a refusal state");
    let disposition = binding.add_mutually_exclusive_group(true);
    binding.add_group_argument(
        disposition,
        flag("--new-pr")
            .help("rebind to the same branch; the next branch commit opens a new pull request"),
    );
    binding.add_group_argument(
        disposition,
        flag("--abandon").help("retire the binding; the milestone is planned again from the trunk"),
    );
    binding.add_argument(Arg::positional("repo"));

    let follow = parser.add_parser("follow");
    follow.set_summary("follow a run or job's events and worker output, read-only");
    let target = follow.add_mutually_exclusive_group(false);
    follow.add_group_argument(target, option("--job").metavar("JOB_ID"));
    follow.add_group_argument(target, option("--run").metavar("RUN_ID"));
    follow.add_argument(
        flag("--from-start")
            .help("replay every event, not only the last follow.replay_events (default 20)"),
    );
    follow.add_argument(Arg::optional_positional("repo").default("."));
}

fn add_settings(parser: &mut ArgumentParser) {
    let settings = parser.add_parser("settings");
    settings.set_summary("show, locate or clean the user settings file");
    settings.add_subparsers("settings_action", true);
    for (name, summary) in [
        (
            "show",
            "print each effective setting and its source (cli, file, default)",
        ),
        ("path", "print the settings file's path"),
        (
            "clean",
            "fill the settings file, then remove the keys this release does not know",
        ),
    ] {
        settings.add_parser(name).set_summary(summary);
    }
}

fn add_telemetry(parser: &mut ArgumentParser) {
    let telemetry = parser.add_parser("telemetry");
    telemetry.set_summary("summarise the recorded jobs' cost, tokens and time, read-only");
    telemetry.add_argument(
        option("--run")
            .metavar("RUN_ID")
            .help("only this run's jobs"),
    );
    telemetry.add_argument(option("--since").metavar("ISO").check(since).help(
        "only jobs created at or after this UTC date or time \
         (YYYY-MM-DD or YYYY-MM-DDTHH:MM:SSZ)",
    ));
    let mut groupings: Vec<&str> = GROUPINGS.iter().map(|(name, _)| *name).collect();
    groupings.sort_unstable();
    telemetry.add_argument(option("--by").choices(groupings).metavar("GROUPING").help(
        "group the jobs: role, model, or role,model for both; harness, \
         role,harness or role,harness,model; action, stage, \
         stage,round (a round counted from job records is marked ~) or \
         work_item,action; review_mode groups review jobs by the mode they ran \
         under and whether it was a lowered-policy review (default: one group)",
    ));
    telemetry.add_argument(
        Arg::optional_positional("repo")
            .help("only this target repository's jobs (default: every target)"),
    );
}

fn add_verify_commands(parser: &mut ArgumentParser) {
    let claude = parser.add_parser("verify-claude");
    claude.set_summary(
        "run the live enforcement probes against the claude build a launch would run and record its digest \
         when every probe holds",
    );
    claude.set_description(
        "Verify the claude build the functional tester would launch (claude on PATH; --claude-binary \
         names a different build to verify). Runs the live enforcement probes and, only when every \
         probe holds and the build's bytes are unchanged by the run, records its SHA-256 in the \
         Controller's runtime root (never in the settings file). COST: up to two short model turns at \
         low effort, using your existing Claude credentials; the usage budget gate is not consulted. \
         Exit 0: the build is verified (newly recorded, already recorded or built in); 20: it is not.",
    );
    claude
        .add_argument(flag("--force").help("probe again even when the build is already admitted"));

    let codex = parser.add_parser("verify-codex");
    codex.set_summary(
        "run the Codex sandbox boundary probes against the codex build a launch would run and record its digest \
         when every probe holds",
    );
    codex.set_description(
        "Verify the codex build a launch would run (codex on PATH; --codex-binary names a different \
         build to verify). Runs the sandbox probes (the modelless `codex sandbox` form, then one short \
         `codex exec` turn) and, only when every probe holds and the build is unchanged by the run, \
         records its SHA-256 in the Controller's runtime root (never in the settings file). COST: one \
         short model turn using your existing Codex credentials; the usage budget gate is not \
         consulted. Nothing launches on the record yet. Exit 0: the build is verified (newly recorded or \
         already recorded); 20: it is not.",
    );
    codex.add_argument(flag("--force").help("probe again even when the build is already recorded"));
    codex.add_argument(
        option("--codex-binary")
            .metavar("PATH")
            .help("verify this codex build instead of the one on PATH"),
    );
}

fn add_notifications(parser: &mut ArgumentParser) {
    let notifications = parser.add_parser("notifications");
    notifications
        .set_summary("show the effective notification table, or send one test event (--test)");
    notifications.add_argument(flag("--test").help(
        "send one info test event through the real transport; exit 0 sent or duplicate, \
         1 rejected or conflict, 3 failed, 2 not configured or disabled",
    ));
}

fn add_usage(parser: &mut ArgumentParser) {
    let usage = parser.add_parser("usage");
    usage.set_summary(
        "show the usage budget, or gate a manual worker on it (check, wait, reserve, renew, release)",
    );
    usage.add_argument(
        option("--provider")
            .choices(["claude", "codex", "all"])
            .help("the provider to show or gate (default: all to show, claude to gate)"),
    );
    // After the subcommand too, without a default that would reset the one before it.
    usage.add_argument(
        flag("--json")
            .suppress_default()
            .help("print one JSON object (also accepted before the subcommand)"),
    );
    let mode = usage.add_mutually_exclusive_group(false);
    usage.add_group_argument(
        mode,
        flag("--check").help(
            "evaluate the budget once: exit 17 on a hold, else 0 (reserves nothing \
             unless --reserve)",
        ),
    );
    usage.add_group_argument(
        mode,
        flag("--wait").help(
            "wait while the budget holds, re-evaluating after each wait; exit 0 only on \
             go, 17 on a cap or when usage.max_wait_seconds is exhausted",
        ),
    );
    usage.add_argument(
        flag("--reserve")
            .help("with --check/--wait: reserve the forecast on go and print the token"),
    );
    usage.add_argument(
        option("--role")
            .metavar("ROLE")
            .help("the worker's role (selects the forecast)"),
    );
    usage.add_argument(
        option("--model")
            .dest("usage_model")
            .check(route_value)
            .metavar("MODEL")
            .help("the worker's model (selects the forecast)"),
    );
    usage.add_argument(
        option("--repo")
            .metavar("PATH")
            .help("the target repository (selects the repository cap and its spend)"),
    );
    usage.add_argument(
        option("--run-id")
            .metavar("ID")
            .help("the run (selects the run cap and its spend)"),
    );
    usage.add_argument(
        option("--renew")
            .metavar("TOKEN")
            .help("extend a reservation's lease, reviving a lapsed one"),
    );
    usage.add_argument(
        option("--release")
            .metavar("TOKEN")
            .help("account a reservation and release it"),
    );
    usage.add_argument(
        option("--outcome")
            .choices(["ok", "not_started"])
            .help("with --release: not_started releases without charging (default: ok)"),
    );
    usage.add_argument(flag("--refresh").help(
        "first re-read the provider's limit by one cheap probe call (a few tokens of your \
         own allowance), record it, then show the view; exit 1 when a probe read nothing \
         (use --provider to probe one)",
    ));
    usage.add_argument(
        option("--stream")
            .metavar("PATH")
            .help("with --release: measure the worker's stream-json output"),
    );
    usage.add_argument(percent("--usage-cap").help(
        "cap the run's Claude usage at PERCENT (default: the usage.run_cap_percent setting)",
    ));
    usage.add_argument(percent("--usage-codex-cap").help(
        "cap the run's Codex usage at PERCENT (default: the usage.codex_run_cap_percent \
         setting)",
    ));
}

/// The parser. `version` gives the lines of `--version` and is called only when that is used.
pub(super) fn build_parser(
    version: impl Fn() -> String + Send + Sync + 'static,
    colorize: bool,
) -> ArgumentParser {
    let mut parser = ArgumentParser::new("workflow-controller");
    add_global_options(&mut parser, version);
    parser.add_subparsers("command", true);
    add_target_commands(&mut parser);
    add_state_commands(&mut parser);
    add_settings(&mut parser);
    add_telemetry(&mut parser);
    add_verify_commands(&mut parser);
    add_notifications(&mut parser);
    add_usage(&mut parser);
    parser.colorize(colorize)
}
