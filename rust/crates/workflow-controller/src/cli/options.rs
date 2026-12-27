//! What the settings and the options of a command say about its workers, its reviewers and its
//! tester, in the form that `explain`, `step` and `run` need.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use workflow_core::errors::WorkflowError;
use workflow_core::pyargparse::ArgValue;
use workflow_core::pyfmt::os::{path_text, py_join, py_realpath};
use workflow_core::pyfmt::py_strip;
use workflow_platform::process::Interrupts;

use super::settings::round_caps_in_force;
use super::{io, Args, Invocation, Result};
use crate::errors::{ControllerError, ErrorKind};
use crate::gitrepo::subprocess::environ;
use crate::model_discovery;
use crate::review::{self, Bounds};
use crate::review_mode::SAME_PROVIDER_HARNESS;
use crate::review_rounds::RoundCaps;
use crate::routing::{
    ModelDiscovery, RouteOverrides, RoutingOptions, RoutingOptionsError, CONFIG_SOURCE_NONE,
    CONFIG_SOURCE_ROUTING_CONFIG, CONFIG_SOURCE_SETTINGS,
};
use crate::settings::{
    EffectiveSettings, HARNESS_MODELS_KEY, REVIEWER_BRIEF_KEY, ROUTING_KEY, SOURCE_CLI, SOURCE_FILE,
};
use crate::value::Value;
use crate::verify_command::{claude_home, codex_home};

/// A reviewer as the settings name it: [`job::Reviewer`](crate::job::Reviewer), with its own texts.
#[derive(Debug)]
pub(super) struct ReviewerOptions {
    pub(super) harness: String,
    pub(super) model: String,
    pub(super) effort: String,
    pub(super) timeout_seconds: u32,
    pub(super) binary: String,
    pub(super) operator_home: PathBuf,
    /// `None` is the built-in brief.
    pub(super) brief: Option<String>,
}

/// The setting `review.mode`, where it came from, and the reviewer of the workers' own provider.
#[derive(Debug)]
pub(super) struct ReviewModeOptions {
    pub(super) mode: String,
    pub(super) source: &'static str,
    pub(super) same_provider: ReviewerOptions,
}

/// The settings of the tester: what [`job::Tester`](crate::job::Tester) needs. The programs are the
/// default ones of their harnesses.
#[derive(Debug)]
pub(super) struct FunctionalOptions {
    pub(super) automated: bool,
    pub(super) timeout_seconds: u32,
    pub(super) host_rerun: bool,
    pub(super) claude_home: PathBuf,
    pub(super) codex_home: PathBuf,
}

/// A setting that is a text and not empty.
fn words<'a>(settings: &'a EffectiveSettings, key: &str) -> Option<&'a str> {
    match settings.get(key) {
        Some(Value::Str(text)) if !text.is_empty() => Some(text),
        _ => None,
    }
}

pub(super) fn is_on(settings: &EffectiveSettings, key: &str) -> bool {
    matches!(settings.get(key), Some(Value::Bool(true)))
}

/// A setting in seconds. The settings are checked: each is in the range of its row.
pub(super) fn seconds(settings: &EffectiveSettings, key: &str) -> u32 {
    match settings.get(key) {
        Some(Value::Int(digits)) => digits.parse().unwrap_or(u32::MAX),
        _ => u32::MAX,
    }
}

/// `_round_caps`
pub(super) fn round_caps(settings: &EffectiveSettings) -> RoundCaps {
    let [local, external] = round_caps_in_force(settings);
    RoundCaps {
        local: local.cap,
        external: external.cap,
    }
}

/// `_build_routing_options`
fn build_routing_options(
    args: &Args,
    settings: &EffectiveSettings,
    discovery: &[(String, ModelDiscovery)],
) -> Result<RoutingOptions, RoutingOptionsError> {
    let word = |dest| args.text(dest).map(str::to_owned);
    let pairs = |dest| match args.0.get(dest) {
        Some(ArgValue::Map(pairs)) => pairs.clone(),
        _ => Vec::new(),
    };
    let names = |models: &Value| match models {
        Value::List(models) => models
            .iter()
            .filter_map(|model| match model {
                Value::Str(model) => Some(model.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    let harness_models = match settings.get(HARNESS_MODELS_KEY) {
        Some(Value::Dict(harnesses)) => harnesses
            .iter()
            .map(|(name, models)| (name.clone(), names(models)))
            .collect(),
        _ => Vec::new(),
    };
    let source = match settings.source(ROUTING_KEY) {
        Some(SOURCE_CLI) => CONFIG_SOURCE_ROUTING_CONFIG,
        Some(SOURCE_FILE) => CONFIG_SOURCE_SETTINGS,
        _ => CONFIG_SOURCE_NONE,
    };
    RoutingOptions::new(RoutingOptions {
        overrides: RouteOverrides {
            cli_model: word("model"),
            cli_effort: word("effort"),
            cli_role_models: pairs("role_model"),
            cli_role_efforts: pairs("role_effort"),
            cli_role_harnesses: pairs("role_harness"),
            config: settings.routing_config.clone(),
        },
        config_source: Some(source.to_owned()),
        harness_models,
        discovery: discovery.to_vec(),
    })
}

/// The harness whose models are not known yet, when that is why its route is refused.
fn unknown_models(refusal: &ControllerError) -> Option<&str> {
    let fact = |name: &str| {
        let found = refusal.evidence.iter().find(|(key, _)| key == name);
        match found {
            Some((_, Value::Str(text))) => Some(text.as_str()),
            _ => None,
        }
    };
    fact("harness").filter(|_| fact("field") == Some("model"))
}

/// `_routing_options`: the routes in force. A model that no table names is looked up at its harness,
/// once. Without `allow_run` only the answer of an earlier look counts, and nothing runs.
pub(super) fn routing_options(
    args: &Args,
    settings: &EffectiveSettings,
    runtime_root: &Path,
    allow_run: bool,
    interrupts: &Interrupts,
) -> Result<RoutingOptions> {
    let mut discovery: Vec<(String, ModelDiscovery)> = Vec::new();
    loop {
        let refusal = match build_routing_options(args, settings, &discovery) {
            Ok(options) => return Ok(options),
            Err(RoutingOptionsError::Value(message)) => {
                return Err(WorkflowError::builtin("ValueError", message).into())
            }
            Err(RoutingOptionsError::Config(refusal)) => refusal,
        };
        let is_new = |name: &&str| !discovery.iter().any(|(known, _)| known == name);
        let is_of_route = refusal.kind.is_a(ErrorKind::RoutingConfigError);
        let name = unknown_models(&refusal).filter(is_new);
        let Some(name) = name.filter(|_| is_of_route).map(str::to_owned) else {
            return Err(refusal.into());
        };
        let found = model_discovery::lookup(
            &name,
            runtime_root,
            SystemTime::now(),
            |command, cwd, env, timeout| {
                let bounds = Bounds {
                    cwd,
                    env,
                    timeout,
                    stdin_text: None,
                };
                review::run_bounded(command, &bounds, None, interrupts)
            },
            review::resolve_binary,
            allow_run,
            None,
        )?;
        discovery.push((name, found));
    }
}

/// `_functional_options`
pub(super) fn functional_options(settings: &EffectiveSettings) -> Result<FunctionalOptions> {
    let env = environ();
    Ok(FunctionalOptions {
        automated: is_on(settings, "functional.automated"),
        timeout_seconds: seconds(settings, "functional.timeout_seconds"),
        host_rerun: is_on(settings, "functional.host_rerun"),
        claude_home: claude_home(&env)?,
        codex_home: codex_home(&env)?,
    })
}

impl Invocation<'_> {
    /// `_reviewer_brief`: the text for the prompt. A settings file that lies in the reviewed
    /// repository or among the kept reviews is not the user's word: a branch could have written it.
    /// Then the built-in brief counts, and the user reads why, once.
    fn reviewer_brief(&mut self, target: &Path, runtime_root: &Path) -> Result<Option<String>> {
        let settings = self.effective();
        let Some(brief) = words(settings, REVIEWER_BRIEF_KEY) else {
            return Ok(None);
        };
        if py_strip(brief).is_empty() {
            return Ok(None);
        }
        let brief = brief.to_owned();
        let shown = path_text(&settings.path);
        let real = py_realpath(&settings.path)?;
        let guarded = [
            ("the repository under review", target.to_owned()),
            (
                "its .ai-review directory",
                py_join(target, Path::new(".ai-review")),
            ),
            (
                "the reviews tree",
                py_join(runtime_root, Path::new("reviews")),
            ),
        ];
        for (what, root) in guarded {
            if !real.starts_with(py_realpath(&root)?) {
                continue;
            }
            if !std::mem::replace(&mut self.brief_warned, true) {
                io::error_line(&format!(
                    "workflow-controller: warning: {shown} lies inside {what}; its \
                     {REVIEWER_BRIEF_KEY} is ignored and the built-in brief is used"
                ));
            }
            return Ok(None);
        }
        Ok(Some(brief))
    }

    /// `_reviewer_options`: the reviewer of `reviewer.harness`. `None` while that is not set.
    pub(super) fn reviewer_options(
        &mut self,
        target: &Path,
        runtime_root: &Path,
    ) -> Result<Option<ReviewerOptions>> {
        let settings = self.effective();
        let Some(Value::Str(harness)) = settings.get("reviewer.harness") else {
            return Ok(None);
        };
        let word = |key, default: &str| words(settings, key).unwrap_or(default).to_owned();
        let mut options = ReviewerOptions {
            harness: harness.clone(),
            model: word("reviewer.model", review::DEFAULT_MODEL),
            effort: word("reviewer.effort", review::DEFAULT_EFFORT),
            timeout_seconds: seconds(settings, "reviewer.timeout_seconds"),
            binary: word("reviewer.binary", review::CODEX.default_binary),
            operator_home: codex_home(&environ())?,
            brief: None,
        };
        options.brief = self.reviewer_brief(target, runtime_root)?;
        Ok(Some(options))
    }

    /// `_review_mode_options`
    pub(super) fn review_mode_options(
        &mut self,
        target: &Path,
        runtime_root: &Path,
    ) -> Result<ReviewModeOptions> {
        let settings = self.effective();
        let word = |key, default: &str| words(settings, key).unwrap_or(default).to_owned();
        let mut options = ReviewModeOptions {
            mode: word("review.mode", ""),
            source: settings.source("review.mode").unwrap_or_default(),
            same_provider: ReviewerOptions {
                harness: SAME_PROVIDER_HARNESS.to_owned(),
                model: word("reviewer.same_provider_model", review::CLAUDE_DEFAULT_MODEL),
                effort: word(
                    "reviewer.same_provider_effort",
                    review::CLAUDE_DEFAULT_EFFORT,
                ),
                timeout_seconds: seconds(settings, "reviewer.timeout_seconds"),
                binary: review::CLAUDE.default_binary.to_owned(),
                operator_home: claude_home(&environ())?,
                brief: None,
            },
        };
        options.same_provider.brief = self.reviewer_brief(target, runtime_root)?;
        Ok(options)
    }
}
