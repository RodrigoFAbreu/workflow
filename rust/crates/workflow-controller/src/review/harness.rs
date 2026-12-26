//! The registered harnesses, and one invocation of Codex.

use std::ffi::OsStr;
use std::path::Path;
use std::time::Duration;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{py_is_file, read_text};
use workflow_core::pyfmt::py_repr_str;
use workflow_platform::process::Interrupts;

use super::attempt::{Attempt, AttemptContext, AttemptError, Compose};
use super::claude::{
    build_claude_home, claude_attempt, claude_end_readings, claude_environment,
    CLAUDE_SYSTEM_LAYER_DIR,
};
use super::command::{argv, check_argv, Kind, Launch};
use super::compose::{compose_requests, composing_run, read_composed, SHOWN};
use super::credentials::{CredentialPlace, CLAUDE_CREDENTIALS, CODEX_CREDENTIALS};
use super::effective::{check_effective, EffectivePlan};
use super::home::{
    build_home, check_features, check_home, check_mcp_list, check_outside_layers, child_environment,
};
use super::policy::{
    CLAUDE_STRIPPED_COPY_PATHS, PRE_STEP_CAPTURED, STRIPPED_COPY_PATHS, SYSTEM_LAYER_DIR,
};
use super::process::{run_bounded, Bounds, OnSpawn};
use super::rollouts::{codex_end_readings, scan_rollouts};
use super::{refuse, JobLayout, Result, ReviewError};
use crate::functional_review::cut;
use crate::gitrepo::Environment;
use crate::value::Value;
use crate::version::read_text_exception;

/// How long a check before the review may take.
const CHECK_LIMIT: Duration = Duration::from_secs(120);

/// What the launch of a review needs to know about its harness.
#[derive(Clone, Copy)]
pub struct ReviewHarness {
    pub name: &'static str,
    /// The provider that a verdict's `Reviewer model` names.
    pub verdict_family: &'static str,
    pub display: &'static str,
    /// The private home and its credential file.
    pub credentials: CredentialPlace,
    /// What the harness would load from the copy of the worktree.
    pub strip_paths: &'static [&'static str],
    pub default_binary: &'static str,
    /// Where the system's configuration of the harness is.
    pub system_dir: &'static str,
    /// The sessions stay after the job, for the usage of later admissions.
    pub keeps_sessions: bool,
    /// Makes the private home and returns the digest of the credential file.
    pub build_home: fn(&JobLayout, &Path) -> Result<String>,
    /// The whole environment, from the job's ownership tag and our own environment.
    pub environment: fn(&JobLayout, &Path, &str, &Environment) -> Environment,
    /// One invocation, with the checks around it.
    pub attempt: fn(&AttemptContext, &str, Option<OnSpawn>) -> Result<Attempt, AttemptError>,
    /// The usage readings that are left in the private home.
    pub end_readings: fn(&Path) -> Result<Vec<Value>, WorkflowError>,
}

pub const CODEX: ReviewHarness = ReviewHarness {
    name: "codex",
    verdict_family: "openai",
    display: "Codex",
    credentials: CODEX_CREDENTIALS,
    strip_paths: &STRIPPED_COPY_PATHS,
    default_binary: "codex",
    system_dir: SYSTEM_LAYER_DIR,
    keeps_sessions: true,
    build_home,
    environment: |layout, binary, tag, inherited| {
        child_environment(layout, binary, OsStr::new(tag), inherited)
    },
    attempt: codex_attempt,
    end_readings: codex_end_readings,
};

pub const CLAUDE: ReviewHarness = ReviewHarness {
    name: "claude",
    verdict_family: "anthropic",
    display: "Claude",
    credentials: CLAUDE_CREDENTIALS,
    strip_paths: &CLAUDE_STRIPPED_COPY_PATHS,
    default_binary: "claude",
    system_dir: CLAUDE_SYSTEM_LAYER_DIR,
    keeps_sessions: false,
    build_home: build_claude_home,
    environment: claude_environment,
    attempt: claude_attempt,
    end_readings: |home| Ok(claude_end_readings(home)),
};

/// All harnesses that a review can run with.
pub const HARNESSES: &[ReviewHarness] = if PRE_STEP_CAPTURED {
    &[CODEX, CLAUDE]
} else {
    &[]
};

/// The harness `name`; one that is not registered refuses.
pub fn harness(name: &str) -> Result<&'static ReviewHarness> {
    let found = HARNESSES.iter().find(|harness| harness.name == name);
    found.ok_or_else(|| {
        let mut names: Vec<&str> = HARNESSES.iter().map(|harness| harness.name).collect();
        names.sort_unstable();
        refuse(
            format!("no review harness is registered as {}", py_repr_str(name)),
            vec![
                ("check", string("harness")),
                ("entry", string(name)),
                (
                    "registered",
                    Value::List(names.into_iter().map(string).collect()),
                ),
            ],
        )
    })
}

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

/// Has Codex compose the configuration of the review and returns its `config/read` answer, with the
/// layers. The command has the overrides of the review itself. It needs no credential and starts no
/// server, hook or notify command.
pub fn compose_config(
    binary: &Path,
    layout: &JobLayout,
    env: &Environment,
    (model, effort): (&str, &str),
    timeout: Duration,
    interrupts: &Interrupts,
) -> Result<Value> {
    let (tree, tmp) = (layout.tree(), layout.tmp());
    let launch = Launch {
        model,
        effort,
        tree: Some(&tree),
        tmpdir: Some(&tmp),
        verdict: None,
    };
    let command = argv(Kind::AppServer, binary, &launch, None)?;
    check_argv(Kind::AppServer, &command, &launch)?;
    let requests = compose_requests(&tree)?;
    let bounds = Bounds {
        cwd: &tree,
        env,
        timeout,
        stdin_text: Some(&requests),
    };
    read_composed(&composing_run(interrupts)(&command, &bounds)?)
}

/// Every refusal that can be decided before Codex reviews: the layers outside of the home, the home,
/// the servers, the features and the composed configuration.
fn preflight(ctx: &AttemptContext, compose: Compose, limit: Duration) -> Result<()> {
    let layout = ctx.layout;
    let (tree, tmp) = (layout.tree(), layout.tmp());
    check_outside_layers(ctx.system_dir)?;
    let launch = Launch {
        model: ctx.model,
        effort: ctx.effort,
        ..Launch::default()
    };
    let bounds = Bounds {
        cwd: &tree,
        env: ctx.env,
        timeout: limit,
        stdin_text: None,
    };
    for kind in [Kind::Mcp, Kind::Features] {
        check_home(layout)?;
        let command = argv(kind, ctx.binary, &launch, None)?;
        check_argv(kind, &command, &launch)?;
        let result = run_bounded(&command, &bounds, None, ctx.interrupts)?;
        if result.exit_code != Some(0) || result.timed_out {
            let name = kind.name();
            let stderr = String::from_utf8_lossy(&result.stderr);
            let facts = vec![
                ("check", string(name)),
                ("value", string(cut(&stderr, SHOWN))),
            ];
            return Err(refuse(format!("`{name} list` did not run"), facts));
        }
        let listing = String::from_utf8_lossy(&result.stdout);
        match kind {
            Kind::Mcp => check_mcp_list(&listing)?,
            _ => check_features(&listing)?,
        }
    }
    check_home(layout)?;
    let plan = EffectivePlan {
        model: ctx.model,
        effort: ctx.effort,
        tree: &tree,
        tmpdir: &tmp,
        codex_home: Some(&layout.codex_home()),
    };
    check_effective(&compose(ctx.env)?, &plan)
}

/// One invocation of Codex: all checks again, the review, then its verdict file and its rollouts.
pub fn codex_attempt(
    ctx: &AttemptContext,
    prompt: &str,
    on_spawn: Option<OnSpawn>,
) -> Result<Attempt, AttemptError> {
    let layout = ctx.layout;
    let limit = ctx.timeout.min(CHECK_LIMIT);
    let own = |env: &Environment| {
        let model = (ctx.model, ctx.effort);
        compose_config(ctx.binary, layout, env, model, limit, ctx.interrupts)
    };
    preflight(ctx, ctx.compose.unwrap_or(&own), limit)?;
    let (tree, tmp, file) = (layout.tree(), layout.tmp(), layout.verdict());
    let launch = Launch {
        model: ctx.model,
        effort: ctx.effort,
        tree: Some(&tree),
        tmpdir: Some(&tmp),
        verdict: Some(&file),
    };
    let command = argv(Kind::Exec, ctx.binary, &launch, Some("-"))?;
    check_argv(Kind::Exec, &command, &launch)?;
    check_home(layout)?;
    check_outside_layers(ctx.system_dir)?;
    let bounds = Bounds {
        cwd: &tree,
        env: ctx.env,
        timeout: ctx.timeout,
        stdin_text: Some(prompt),
    };
    let run = run_bounded(&command, &bounds, on_spawn, ctx.interrupts)?;
    let scan = scan_rollouts(&layout.codex_home()).map_err(ReviewError::from)?;
    let verdict = if py_is_file(&file) {
        let text = read_text(&file).map_err(|fail| read_text_exception(&file, fail));
        text.map_err(ReviewError::from)?
    } else {
        String::new()
    };
    Ok(Attempt {
        run,
        verdict,
        limit_error: scan.limit_error,
        limit_detail: scan.limit_detail,
        subagents: scan.subagents,
        readings: None,
        failure: None,
        first_readings: None,
        figures: None,
        reasoning: Ok(Value::None),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review_mode::{distinct_harness, harness_family};

    #[test]
    fn a_harness_has_the_family_of_its_provider() {
        for own in HARNESSES {
            assert_eq!(harness_family(own.name), Some(own.verdict_family));
        }
        let distinct = |name| distinct_harness(Some(name), None).unwrap();
        assert_eq!(
            (distinct("claude"), distinct("codex")),
            (None, Some("codex"))
        );
    }
}
