//! Operations of `forge` and `checkpoint_claims`: one, `forge.call`, whose first argument names the
//! module and its function. `rust/parity/components/controller/adapters/forge_wrappers.py` is the Python side.

use std::path::Path;

use workflow_core::git::Timeout;
use workflow_core::pyfmt::conv::PyInt;

use super::{text, Args, BadRequest, Op, Outcome};
use crate::checkpoint_claims::{self as claims, ClaimsError};
use crate::forge::{self, Checks, Forge, ForgeFailure, GhForge, PullRequest, Release, Run};
use crate::gitrepo;
use crate::value::Value;

pub(super) const OPS: &[(&str, Op)] = &[("forge.call", call)];

impl From<ClaimsError> for Outcome {
    fn from(error: ClaimsError) -> Self {
        match error {
            ClaimsError::Refused(error) => Outcome::Refusal {
                class: claims::ManagedStateRefused::CODE.to_owned(),
                code: claims::ManagedStateRefused::CODE.to_owned(),
                message: error.message,
                evidence: Value::Dict(error.evidence),
            },
            ClaimsError::Raised(error) => Outcome::Exception {
                class: error.class_name().to_owned(),
                message: error.message(),
            },
        }
    }
}

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn optional(value: Option<String>) -> Value {
    value.map_or(Value::None, Value::Str)
}

fn strings(values: &[&str]) -> Value {
    Value::List(values.iter().copied().map(string).collect())
}

fn int(value: &PyInt) -> Value {
    Value::Int(format!(
        "{}{}",
        if value.neg { "-" } else { "" },
        value.digits
    ))
}

fn dict<const N: usize>(items: [(&str, Value); N]) -> Value {
    Value::Dict(items.map(|(key, value)| (key.to_owned(), value)).into())
}

pub(super) fn pull_request(pr: PullRequest) -> Value {
    dict([
        ("number", int(&pr.number)),
        ("state", string(pr.state)),
        ("is_draft", Value::Bool(pr.is_draft)),
        ("head_ref", string(pr.head_ref)),
        ("head_oid", string(pr.head_oid)),
        ("base_ref", string(pr.base_ref)),
        ("is_cross_repository", Value::Bool(pr.is_cross_repository)),
        ("url", string(pr.url)),
        ("merged_at", optional(pr.merged_at)),
        ("merge_commit", optional(pr.merge_commit)),
        ("title", string(pr.title)),
        ("body", string(pr.body)),
        ("merge_state", string(pr.merge_state)),
    ])
}

fn checks(checks: Checks) -> Value {
    let outcome = checks.outcome();
    let listed = match checks {
        Checks::Checks(listed) => listed,
        Checks::NoChecks => Vec::new(),
    };
    let listed = listed.into_iter().map(|check| {
        dict([
            ("name", string(check.name)),
            ("state", string(check.state)),
            ("bucket", string(check.bucket)),
        ])
    });
    dict([
        ("outcome", string(outcome)),
        ("checks", Value::List(listed.collect())),
    ])
}

pub(super) fn release(release: Release) -> Value {
    let assets = release
        .assets
        .iter()
        .map(|asset| dict([("name", string(&asset.name)), ("size", int(&asset.size))]));
    dict([
        ("tag", string(release.tag)),
        ("is_draft", Value::Bool(release.is_draft)),
        ("url", string(release.url)),
        ("assets", Value::List(assets.collect())),
    ])
}

fn run(run: Run) -> Value {
    dict([
        ("id", int(&run.id)),
        ("workflow", string(run.workflow)),
        ("status", string(run.status)),
        ("conclusion", optional(run.conclusion)),
        ("attempt", int(&run.attempt)),
        ("url", string(run.url)),
    ])
}

fn answer<T>(result: Result<T, ForgeFailure>, shown: impl FnOnce(T) -> Value) -> Outcome {
    result.map_or_else(Outcome::from, |found| Outcome::Value(shown(found)))
}

/// The value of a keyword argument, `None` when it is absent or null.
fn option<'a>(args: &'a Args, name: &str) -> Option<&'a Value> {
    args.optional(usize::MAX, name)
        .filter(|value| !matches!(value, Value::None))
}

fn number(value: &Value) -> Result<PyInt, BadRequest> {
    match value {
        Value::Int(digits) => Ok(PyInt {
            neg: digits.starts_with('-'),
            digits: digits.trim_start_matches('-').to_owned(),
        }),
        other => Err(BadRequest(format!("expected an integer, not {other:?}"))),
    }
}

fn apply_timeout(args: &Args) -> Result<(), BadRequest> {
    let timeout = match option(args, "timeout") {
        None => return Ok(()),
        Some(Value::Float(seconds)) => Timeout::Float(*seconds),
        Some(Value::Int(digits)) => digits
            .parse()
            .map(Timeout::Int)
            .map_err(|_| BadRequest("timeout".to_owned()))?,
        Some(_) => return Err(BadRequest("timeout must be a number".to_owned())),
    };
    gitrepo::set_process_timeout_seconds(Some(timeout));
    Ok(())
}

fn call(args: &Args) -> Result<Outcome, BadRequest> {
    let name = text(args.required(0, "name")?)?;
    apply_timeout(args)?;
    match name.split_once('.') {
        Some(("forge", name)) => forge_call(name, args),
        Some(("checkpoint_claims", name)) => claims_call(name, args),
        _ => Err(BadRequest(format!("no module of {name}"))),
    }
}

fn forge_call(name: &str, args: &Args) -> Result<Outcome, BadRequest> {
    // The arguments after the method's name.
    let any = |index: usize| args.required(index + 1, "argument");
    let arg = |index: usize| text(any(index)?);
    let maybe = |name: &str| option(args, name).map(text).transpose();
    let files = |index: usize| match any(index)? {
        Value::List(items) => items
            .iter()
            .map(|item| text(item).map(Path::new))
            .collect::<Result<Vec<&Path>, _>>(),
        other => Err(BadRequest(format!("expected a list, not {other:?}"))),
    };

    if let Some(limit) = option(args, "pr_list_limit") {
        let limit = number(limit)?.digits.parse();
        let limit = limit.map_err(|_| BadRequest("pr_list_limit".to_owned()))?;
        forge::set_process_pr_list_limit(Some(limit));
    }
    match name {
        "constants" => return Ok(Outcome::Value(forge_constants())),
        "same_text" => {
            let same = forge::same_text(arg(0)?, arg(1)?);
            return Ok(Outcome::Value(Value::Bool(same)));
        }
        "vet_gh" => {
            let vetted = forge::vet_gh(arg(0)?, Path::new(arg(1)?));
            return Ok(answer(vetted, |()| Value::None));
        }
        "adapter_for" => return Ok(adapter(arg(0)?)),
        _ => {}
    }

    let repository = maybe("repository")?.unwrap_or("owner/name");
    let gh = GhForge::new(repository, None)
        .with_gh(maybe("gh")?.unwrap_or("gh"))
        .with_vet_root(maybe("vet_root")?.map(Into::into));
    let nothing = |()| Value::None;
    let identity = |found: forge::RepositoryIdentity| {
        dict([
            ("name_with_owner", string(found.name_with_owner)),
            ("url", string(found.url)),
        ])
    };
    Ok(match name {
        "repository_identity" => answer(gh.repository_identity(), identity),
        "verify_repository" => answer(gh.verify_repository(), identity),
        "list_prs" => answer(gh.list_prs(arg(0)?), |prs| {
            Value::List(prs.into_iter().map(pull_request).collect())
        }),
        "view_pr" => answer(gh.view_pr(&number(any(0)?)?), pull_request),
        "create_draft_pr" => answer(
            gh.create_draft_pr(arg(0)?, arg(1)?, arg(2)?, arg(3)?),
            pull_request,
        ),
        "mark_ready" => answer(gh.mark_ready(&number(any(0)?)?), nothing),
        "edit_pr" => answer(
            gh.edit_pr(&number(any(0)?)?, maybe("title")?, maybe("body")?),
            pull_request,
        ),
        "merge_squash" => {
            let needed = |name: &str| text(args.required(usize::MAX, name)?);
            let (head, subject, body) = (needed("head")?, needed("subject")?, needed("body")?);
            answer(
                gh.merge_squash(&number(any(0)?)?, head, subject, body),
                nothing,
            )
        }
        "pr_checks" => answer(gh.pr_checks(&number(any(0)?)?), checks),
        "query_pull_requests" => answer(gh.query_pull_requests(arg(0)?), Value::Str),
        "commit_runs" => answer(gh.commit_runs(arg(0)?, arg(1)?, arg(2)?), |runs| {
            Value::List(runs.into_iter().map(run).collect())
        }),
        "view_release" => answer(gh.view_release(arg(0)?), |found| {
            found.map_or(Value::None, release)
        }),
        "create_release" => answer(
            gh.create_release(arg(0)?, &files(1)?, arg(2)?, arg(3)?),
            nothing,
        ),
        "upload_assets" => answer(gh.upload_assets(arg(0)?, &files(1)?), nothing),
        "publish_draft" => answer(gh.publish_draft(arg(0)?), nothing),
        "download_assets" => answer(gh.download_assets(arg(0)?, Path::new(arg(1)?)), nothing),
        _ => return Err(BadRequest(format!("no method {name}"))),
    })
}

fn adapter(kind: &str) -> Outcome {
    let found = match forge::adapter_for(kind) {
        Ok(found) => found,
        Err(error) => return error.into(),
    };
    let built = (found.implementation)("owner/name", None, None);
    let can = found.capabilities;
    Outcome::Value(dict([
        ("kind", string(found.kind)),
        ("repository", string(built.repository())),
        (
            "capabilities",
            dict([
                ("pull_requests", Value::Bool(can.pull_requests)),
                ("draft_pull_requests", Value::Bool(can.draft_pull_requests)),
                ("squash_merge", Value::Bool(can.squash_merge)),
                ("check_reports", Value::Bool(can.check_reports)),
                (
                    "releases_with_assets",
                    Value::Bool(can.releases_with_assets),
                ),
            ]),
        ),
    ]))
}

fn forge_constants() -> Value {
    let kinds: Vec<&str> = forge::FORGES.iter().map(|adapter| adapter.kind).collect();
    let size = |n: usize| Value::Int(n.to_string());
    dict([
        ("PR_FIELDS", string(forge::PR_FIELDS)),
        ("RELEASE_FIELDS", string(forge::RELEASE_FIELDS)),
        ("CHECK_FIELDS", string(forge::CHECK_FIELDS)),
        ("RUN_FIELDS", string(forge::RUN_FIELDS)),
        ("REPORT_QUERY_FIELDS", string(forge::REPORT_QUERY_FIELDS)),
        ("REPORT_QUERY_LIMIT", size(forge::REPORT_QUERY_LIMIT)),
        ("PR_LIST_LIMIT", size(forge::PR_LIST_LIMIT)),
        ("pr_list_limit", size(forge::pr_list_limit())),
        ("CHECK_BUCKETS", strings(forge::CHECK_BUCKETS)),
        ("PR_STATES", strings(forge::PR_STATES)),
        (
            "GH_EXIT_CHECKS_PENDING",
            Value::int(forge::GH_EXIT_CHECKS_PENDING.into()),
        ),
        ("FORGES", strings(&kinds)),
    ])
}

fn claims_call(name: &str, args: &Args) -> Result<Outcome, BadRequest> {
    let any = |index: usize| args.required(index + 1, "argument");
    let arg = |index: usize| text(any(index)?);
    let path = |found: std::path::PathBuf| Outcome::Value(string(found.to_string_lossy()));
    let hash = |found: Result<String, workflow_core::errors::WorkflowError>| {
        found.map_or_else(
            |error| ClaimsError::from(error).into(),
            |found| Outcome::Value(string(found)),
        )
    };
    Ok(match name {
        "constants" => Outcome::Value(claims_constants()),
        "claim_path" => path(claims::claim_path(Path::new(arg(0)?), arg(1)?)),
        "witness_path" => path(claims::witness_path(Path::new(arg(0)?), arg(1)?)),
        "request_projection_sha256" => hash(claims::request_projection_sha256(any(0)?)),
        "resolution_projection_sha256" => hash(claims::resolution_projection_sha256(any(0)?)),
        "check" => {
            let runner =
                gitrepo::subprocess_runner(Some(gitrepo::git_environ(gitrepo::Work::Read)), None);
            claims::check(Path::new(arg(0)?), arg(1)?, &runner)
                .map_or_else(Outcome::from, |()| Outcome::Value(Value::None))
        }
        _ => return Err(BadRequest(format!("no function {name}"))),
    })
}

fn claims_constants() -> Value {
    let causes: Vec<&str> = claims::CAUSES.iter().map(|cause| cause.name()).collect();
    let remedies = claims::CAUSES
        .iter()
        .map(|cause| (cause.name().to_owned(), string(cause.remedy())));
    dict([
        ("CLAIMS_RELDIR", string(claims::CLAIMS_RELDIR)),
        (
            "WITNESS_SCHEMA_VERSION",
            Value::int(claims::WITNESS_SCHEMA_VERSION),
        ),
        ("WITNESS_STATUSES", strings(claims::WITNESS_STATUSES)),
        ("OPEN_STATUSES", strings(claims::OPEN_STATUSES)),
        (
            "RESOLUTION_TIME_KEYS",
            strings(claims::RESOLUTION_TIME_KEYS),
        ),
        ("STATE_PATH", string(claims::STATE_PATH)),
        (
            "INSTALLATION_RECORD_PATH",
            string(claims::INSTALLATION_RECORD_PATH),
        ),
        (
            "LIFECYCLE_MIN_RELEASE",
            string(claims::LIFECYCLE_MIN_RELEASE),
        ),
        ("MAX_BYTES", Value::Int(claims::MAX_BYTES.to_string())),
        ("REMEDIES", Value::Dict(remedies.collect())),
        ("CAUSES", strings(&causes)),
    ])
}
