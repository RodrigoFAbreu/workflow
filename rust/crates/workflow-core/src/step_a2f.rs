//! PR review, gate-policy adoption, retention and legacy retirement steps.

use std::path::Path;

use serde_json::{json, Value};

use crate::constants::{
    DEFAULT_STATE_PATH, GATE_POLICY_ADOPTION_SCOPE, GATE_POLICY_ADOPTION_TRAILER,
    LEGACY_RETIREMENT_CONFIRMATION_PREFIX, LEGACY_RETIREMENT_FIELDS, LEGACY_RETIREMENT_TRAILER,
};
use crate::forge::{DefaultRun, Forge, SystemEnviron};
use crate::gate_policy::validate_gate_policy_confirmation;
use crate::gate_policy_history::{
    assert_gate_policy_fields_unchanged_or_tightened, effective_policy, Gp,
};
use crate::git_state::{read_json_at_commit_or_empty, Scope};
use crate::git_transitions::{assert_index_clean_apart_from_state, stage_state_for_commit};
use crate::git_transitions_5c::validate_legacy_retirement_commit;
use crate::git_transitions_5f_policy::{
    begin_pr_review as frozen_begin_pr_review, gate_policy_adoption_preview,
    validate_gate_policy_adoption_commit, PrForge,
};
use crate::pure_state::adoption::record_gate_policy_adoption;
use crate::pure_state::confirmation::validate_user_only_confirmation;
use crate::pure_state::legacy_items::retire_legacy_work_item;
use crate::pure_state::policy_records::mark_pr_key_applied;
use crate::pyfmt::datetime::{fromisoformat, Parsed};
use crate::pyfmt::{py_eq, py_repr_str};
use crate::retention::{
    archive_item, platform_ok, prune_archives, remove_item, ApplyOptions, ReportContext,
    ReportError, DEFAULT_ARCHIVE_ROOT, DEFAULT_TTL_DAYS,
};
use crate::step_cli::{refusal, refusal_with, Ctx, Done, Opt, StepDef, StepError};
use crate::step_txn::{commit_argv, pending_field_set, with_locks, Txn};

type S<T> = Result<T, StepError>;

const ITEM: Opt = Opt::required_any("--work-item");
const CONFIRMATION: Opt = Opt::required_any("--confirmation");
const ATTRIBUTION: Opt = Opt::repeated("--attribution");
const MODES: &[&str] = &["archive_then_remove", "remove_only"];

pub static STEPS: [StepDef; 8] = [
    StepDef {
        noun: "pr",
        verb: "begin-review",
        options: &[ITEM],
        item: true,
        run: begin_review,
    },
    StepDef {
        noun: "pr",
        verb: "mark-applied",
        options: &[ITEM, Opt::required_any("--key")],
        item: true,
        run: mark_applied,
    },
    StepDef {
        noun: "policy",
        verb: "preview",
        options: &[],
        item: false,
        run: preview_policy,
    },
    StepDef {
        noun: "policy",
        verb: "adopt",
        options: &[CONFIRMATION, ATTRIBUTION],
        item: false,
        run: adopt_policy,
    },
    StepDef {
        noun: "archive",
        verb: "preview",
        options: &[ITEM],
        item: false,
        run: preview_archive,
    },
    StepDef {
        noun: "archive",
        verb: "apply",
        options: &[ITEM, Opt::required("--mode", MODES), CONFIRMATION],
        item: false,
        run: apply_archive,
    },
    StepDef {
        noun: "archive",
        verb: "prune",
        options: &[
            Opt {
                required: true,
                ..Opt::repeated("--work-item")
            },
            Opt::any("--confirmation"),
        ],
        item: false,
        run: prune,
    },
    StepDef {
        noun: "legacy",
        verb: "retire",
        options: &[ITEM, CONFIRMATION, ATTRIBUTION],
        item: true,
        run: retire,
    },
];

fn option<'a>(ctx: &'a Ctx<'_>, name: &str) -> &'a str {
    ctx.opts.get(name).expect("required option")
}

fn gp<'a>(ctx: &'a Ctx<'_>) -> Gp<'a> {
    Gp::new(ctx.seams.git, ctx.seams.cache)
}

fn forge<'a>(ctx: &'a Ctx<'_>) -> Forge<'a> {
    Forge {
        git: ctx.seams.git,
        temp: ctx.seams.temp,
        environ: &SystemEnviron,
    }
}

fn done(result: &'static str, fields: Vec<(&'static str, Value)>) -> Done {
    Done {
        result,
        fields,
        commit: None,
    }
}

fn begin_review(ctx: &mut Ctx<'_>) -> S<Done> {
    let forge = forge(ctx);
    let pr = ctx.acceptance_forge.unwrap_or(PrForge {
        forge: &forge,
        run: &DefaultRun,
        resolve: None,
    });
    let outcome = frozen_begin_pr_review(
        gp(ctx),
        ctx.seams.temp,
        pr,
        &ctx.repo_root,
        &json!(ctx.work_item_id),
        &json!(ctx.now),
        &Value::Null,
    )
    .map_err(pr_error)?;
    let result = match outcome["result"].as_str().expect("PR review result") {
        "reopened" => "reopened",
        "already_reopened" => "already_reopened",
        "nothing_to_apply" => "nothing_to_apply",
        "pr_fact_refreshed" => "pr_fact_refreshed",
        code => {
            return Err(refusal_with(
                "EvidenceRefusedError",
                code,
                Some(code.to_owned()),
                Some(outcome.clone()),
            ))
        }
    };
    Ok(done(
        result,
        fields(&outcome, &["phase", "cause", "key", "reopened"]),
    ))
}

fn pr_error(error: crate::wferr::Error) -> StepError {
    if !crate::forge::is_forge_error(&error) {
        return error.into();
    }
    let class = error.class_name();
    let code = match class {
        "ForgeUnavailableError" => "forge_unavailable",
        "ForgeUndecidableError" => "forge_undecidable",
        "ForgeProvenanceRequiredError" => "forge_provenance_required",
        "ForgeDigestMismatchError" => "forge_digest_mismatch",
        "ForgeRepositoryMismatchError" => "forge_repository_mismatch",
        "ForgeUnparseableError" => "forge_unparseable",
        _ => "forge_error",
    };
    refusal_with(class, error.message(), Some(code.to_owned()), None)
}

fn fields(value: &Value, keys: &[&'static str]) -> Vec<(&'static str, Value)> {
    keys.iter().map(|&key| (key, value[key].clone())).collect()
}

fn transaction<T>(ctx: &Ctx<'_>, body: impl FnOnce(&mut Txn<'_>) -> S<T>) -> S<T> {
    with_locks(ctx.seams.git, ctx.seams.temp, &ctx.repo_root, None, body)
}

fn mark_applied(ctx: &mut Ctx<'_>) -> S<Done> {
    let key = option(ctx, "--key");
    let id = &ctx.work_item_id;
    let now = &ctx.now;
    let mut changed = false;
    transaction(ctx, |txn| {
        txn.publish(|state| {
            let updated = mark_pr_key_applied(state, id, key, now)?;
            changed = !py_eq(&updated, state);
            Ok(updated.into_owned())
        })?;
        Ok(done(
            if changed {
                "applied"
            } else {
                "already_applied"
            },
            vec![("key", json!(key))],
        ))
    })
}

fn preview_policy(ctx: &mut Ctx<'_>) -> S<Done> {
    let preview = gate_policy_adoption_preview(gp(ctx), &ctx.repo_root)?;
    Ok(done(
        "preview",
        fields(
            &preview,
            &[
                "digest",
                "digest_prefix",
                "policy",
                "resolved",
                "current",
                "loosened",
                "tightened",
                "lowered",
                "floor_reset_to",
                "floor_before",
                "stales",
                "provenance_ok",
                "adoption_merge",
                "adoption_merge_notice",
            ],
        ),
    ))
}

fn head_state(ctx: &Ctx<'_>) -> S<Value> {
    Ok(read_json_at_commit_or_empty(
        ctx.seams.git,
        &ctx.repo_root,
        "HEAD",
        DEFAULT_STATE_PATH,
    )?)
}

fn adopt_policy(ctx: &mut Ctx<'_>) -> S<Done> {
    let cx = gp(ctx);
    let root = &ctx.repo_root;
    let preview = gate_policy_adoption_preview(cx, root)?;
    let confirmation = json!(option(ctx, "--confirmation"));
    validate_gate_policy_confirmation(&confirmation, &preview["digest"])?;
    assert_index_clean_apart_from_state(cx.git, root)?;
    let [adoption, floor] = GATE_POLICY_ADOPTION_SCOPE else {
        unreachable!("adoption scope")
    };
    transaction(ctx, |txn| {
        // Rebuild a pending adoption with the previous committed adoption as its parent.
        // An unreadable HEAD state only disables pending recovery: Python never reads HEAD
        // here, so the frozen path then runs and reports whatever it reports.
        let head = head_state(ctx).unwrap_or(Value::Null);
        let mut recovered = false;
        let state = txn.publish_for_commit(|state| {
            let now = json!(ctx.now);
            let mut base = state.clone();
            let pending = &state[*adoption];
            // The confirmation, digest and difference checks are a fast pre-filter. The guard
            // is the full rebuild from HEAD with the stored clock reproducing the working state.
            if !head.is_null()
                && pending["confirmation"] == confirmation
                && pending["adopted_at"].is_string()
                && pending["sha256"] == preview["digest"]
            {
                if let Some(base) = base.as_object_mut() {
                    for key in [*adoption, *floor] {
                        if let Some(value) = head.get(key) {
                            base.insert(key.to_owned(), value.clone());
                        } else {
                            base.remove(key);
                        }
                    }
                }
                let rebuilt = record_gate_policy_adoption(
                    &base,
                    &preview["policy"],
                    &confirmation,
                    &pending["adopted_at"],
                    &preview["lowered"],
                );
                if rebuilt.is_ok_and(|candidate| py_eq(&candidate, state))
                    && !py_eq(&head[*adoption], pending)
                {
                    recovered = true;
                    return Ok(state.clone());
                }
            }
            Ok(record_gate_policy_adoption(
                state,
                &preview["policy"],
                &confirmation,
                &now,
                &preview["lowered"],
            )?)
        })?;
        stage_state_for_commit(
            cx.git,
            root,
            &Scope::TopLevel(
                GATE_POLICY_ADOPTION_SCOPE
                    .iter()
                    .map(|s| (*s).into())
                    .collect(),
            ),
        )?;
        let prefix = preview["digest_prefix"].as_str().expect("digest prefix");
        let digest = preview["digest"].as_str().expect("digest");
        let commit = txn.commit(&commit_argv(
            &format!("chore: adopt gate policy {prefix}"),
            &ctx.opts.all("--attribution"),
            &[format!("{GATE_POLICY_ADOPTION_TRAILER}: {digest}")],
        ))?;
        validate_gate_policy_adoption_commit(cx, root, &commit)?;
        cx.cache.clear();
        let effective = effective_policy(cx, root, &state, false)?;
        Ok(Done {
            result: "adopted",
            fields: vec![
                ("commit_sha", json!(commit)),
                ("digest", json!(digest)),
                ("lowered", preview["lowered"].clone()),
                ("effective_policy", effective["policy"].clone()),
                ("source", effective["source"].clone()),
                ("adoption_merge", effective["adoption_merge"].clone()),
                ("recovered", json!(recovered)),
            ],
            commit: Some(commit),
        })
    })
}

fn retire(ctx: &mut Ctx<'_>) -> S<Done> {
    let git = ctx.seams.git;
    let root = &ctx.repo_root;
    let id = &ctx.work_item_id;
    let id_value = json!(id);
    let confirmation = option(ctx, "--confirmation");
    let text = json!(confirmation);
    transaction(ctx, |txn| {
        // An unreadable HEAD state only disables pending recovery: Python never reads HEAD
        // here, so the frozen path then runs and reports whatever it reports.
        let head = head_state(ctx).unwrap_or(Value::Null);
        let prior = &head["work_items"][id];
        let mut recovered = false;
        txn.publish_for_commit(|state| {
            let item = &state["work_items"][id];
            if !head.is_null()
                && pending_field_set(
                    Some(prior),
                    item,
                    LEGACY_RETIREMENT_FIELDS,
                    &["phase", "state_revision"],
                )
                && item["last_transition"].is_string()
            {
                validate_user_only_confirmation(&text, &id_value, &json!("retirement"))?;
                let mut before = state.clone();
                before["work_items"][id] = prior.clone();
                let rebuilt =
                    retire_legacy_work_item(&before, &id_value, &item["last_transition"], &text);
                if rebuilt.is_ok_and(|candidate| py_eq(&candidate, state)) {
                    recovered = true;
                    return Ok(state.clone());
                }
            }
            retire_legacy_work_item(state, &id_value, &json!(ctx.now), &text)
        })?;
        stage_state_for_commit(git, root, &Scope::WorkItem(id.clone()))?;
        let mut argv = commit_argv(
            &format!("chore(workflow): legacy retire {id}"),
            &ctx.opts.all("--attribution"),
            &[
                format!("{LEGACY_RETIREMENT_TRAILER}: {id}"),
                format!("Workflow-Work-Item: {id}"),
            ],
        );
        let confirmation = crate::pyfmt::py_split_ws(confirmation).join(" ");
        argv.splice(
            5..5,
            [
                "-m".into(),
                format!("{LEGACY_RETIREMENT_CONFIRMATION_PREFIX} {confirmation}"),
            ],
        );
        let commit = txn.commit(&argv)?;
        assert_gate_policy_fields_unchanged_or_tightened(gp(ctx), root, &json!(commit))?;
        validate_legacy_retirement_commit(git, root, &commit, id)?;
        Ok(Done {
            result: "retired",
            fields: vec![
                ("commit_sha", json!(commit)),
                ("phase", json!("MILESTONE_COMPLETE")),
                ("technical_approval_basis", json!("LEGACY_V1")),
                ("recovered", json!(recovered)),
            ],
            commit: Some(commit),
        })
    })
}

fn report_context<'a>(ctx: &'a Ctx<'_>) -> ReportContext<'a> {
    let (forge, run, resolve) = match ctx.acceptance_forge {
        Some(pr) => (
            Forge {
                git: pr.forge.git,
                temp: pr.forge.temp,
                environ: pr.forge.environ,
            },
            pr.run,
            pr.resolve,
        ),
        None => (forge(ctx), &DefaultRun as &dyn crate::forge::GhRunner, None),
    };
    ReportContext {
        forge,
        run,
        resolve,
        platform_ok: platform_ok(),
    }
}

fn retention_options(now: &str, apply: bool) -> S<ApplyOptions<'static>> {
    let Parsed::Aware(instant) = fromisoformat(now) else {
        return Err(StepError::Invalid(format!(
            "--now {} is not an aware ISO8601 timestamp",
            py_repr_str(now)
        )));
    };
    let Parsed::Aware(epoch) = fromisoformat("1970-01-01T00:00:00Z") else {
        unreachable!("Unix epoch")
    };
    Ok(ApplyOptions {
        archive_root: Path::new(DEFAULT_ARCHIVE_ROOT),
        now: (instant - epoch) as i64,
        apply,
        zstd: None,
    })
}

fn retention_refusal(error: ReportError) -> StepError {
    match error {
        ReportError::Python(error) => error.into(),
        ReportError::Refused(error) => refusal_with(
            "RetentionError",
            error.message,
            Some(error.code),
            Some(json!({"next_step": error.next_step})),
        ),
    }
}

fn archive_id(ctx: &mut Ctx<'_>) -> S<()> {
    let id = option(ctx, "--work-item");
    check_id(id)?;
    ctx.work_item_id = id.to_owned();
    ctx.work_item_source = "argument";
    Ok(())
}

fn check_id(id: &str) -> S<()> {
    if valid_id(id) {
        Ok(())
    } else {
        Err(StepError::Invalid(format!(
            "invalid work item id {}",
            py_repr_str(id)
        )))
    }
}

fn valid_id(id: &str) -> bool {
    id.len() <= 64
        && id
            .as_bytes()
            .first()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        && id.bytes().all(id_byte)
}

fn id_byte(byte: u8) -> bool {
    byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_')
}

// Python's case-insensitive matching of ASCII letters admits these four Unicode characters.
fn confirmation_match_text(text: &str) -> String {
    text.chars()
        .map(|ch| match ch {
            'İ' | 'ı' => 'i',
            'ſ' => 's',
            'K' => 'k',
            _ => ch.to_ascii_lowercase(),
        })
        .collect()
}

fn retention_view(result: Result<Value, ReportError>) -> S<(Value, Option<String>)> {
    match result {
        Ok(value) => Ok((value, None)),
        Err(ReportError::Refused(error)) => Ok((
            json!({"code": error.code, "message": error.message, "next_step": error.next_step}),
            Some(error.code),
        )),
        Err(ReportError::Python(error)) => Err(error.into()),
    }
}

/// The code of a pair of previews that admits no mode: the archive's, unless `remove` says whose
/// archive it is.
fn code_shown(archive: Option<String>, remove: Option<String>) -> Option<String> {
    match remove.as_deref() {
        Some("archive_foreign" | "archive_unproven") => remove,
        _ => archive.or(remove),
    }
}

fn preview_archive(ctx: &mut Ctx<'_>) -> S<Done> {
    archive_id(ctx)?;
    let id = &ctx.work_item_id;
    let report = report_context(ctx);
    let options = retention_options(&ctx.now, false)?;
    let (archive, archive_code) =
        retention_view(archive_item(&report, &ctx.repo_root, id, &options))?;
    let (remove, remove_code) = retention_view(remove_item(&report, &ctx.repo_root, id, &options))?;
    let evidence = vec![("archive_preview", archive), ("remove_preview", remove)];
    let mode = match (archive_code.as_deref(), remove_code.as_deref()) {
        (None, Some("not_archived")) => MODES[0],
        (Some("already_archived"), None) => MODES[1],
        _ => {
            return Err(refusal_with(
                "RetentionError",
                "archive and remove previews do not admit an apply mode",
                code_shown(archive_code, remove_code),
                Some(
                    evidence
                        .into_iter()
                        .map(|(key, value)| (key.to_owned(), value))
                        .collect::<serde_json::Map<_, _>>()
                        .into(),
                ),
            ));
        }
    };
    let mut result = evidence;
    result.push(("mode", json!(mode)));
    Ok(done("preview", result))
}

fn confirmation_rejected() -> StepError {
    refusal(
        "UserConfirmationRejectedError",
        "confirmation does not name this retention operation",
    )
}

fn apply_archive(ctx: &mut Ctx<'_>) -> S<Done> {
    archive_id(ctx)?;
    let id = &ctx.work_item_id;
    let options = retention_options(&ctx.now, true)?;
    let normalized = crate::pyfmt::py_split_ws(option(ctx, "--confirmation")).join(" ");
    let phrase = format!("archive and remove the review folder of {id}");
    let normalized = confirmation_match_text(&normalized);
    if !normalized.match_indices(&phrase).any(|(start, _)| {
        !normalized
            .as_bytes()
            .get(start + phrase.len())
            .is_some_and(|byte| id_byte(*byte))
    }) {
        return Err(confirmation_rejected());
    }
    let report = report_context(ctx);
    let mode = option(ctx, "--mode");
    let archive = if mode == MODES[0] {
        archive_item(&report, &ctx.repo_root, id, &options).map_err(retention_refusal)?
    } else {
        Value::Null
    };
    let remove = remove_item(&report, &ctx.repo_root, id, &options).map_err(retention_refusal)?;
    Ok(done(
        "removed",
        vec![
            ("mode", json!(mode)),
            ("archive", archive),
            ("remove", remove),
        ],
    ))
}

fn prune(ctx: &mut Ctx<'_>) -> S<Done> {
    use std::collections::BTreeSet;
    let ids = ctx.opts.all("--work-item");
    for id in &ids {
        check_id(id)?;
    }
    let mut names = BTreeSet::new();
    for id in &ids {
        if !names.insert(id.clone()) {
            return Err(StepError::Invalid(format!(
                "duplicate work item id {}",
                py_repr_str(id)
            )));
        }
    }
    let confirmation = ctx.opts.get("--confirmation");
    let options = retention_options(&ctx.now, confirmation.is_some())?;
    if let Some(text) = confirmation {
        let text = crate::pyfmt::py_split_ws(text).join(" ");
        let mut matches = text
            .char_indices()
            .filter_map(|(start, _)| {
                const PREFIX: &str = "prune the archives ";
                let tail = &text[start..];
                let end = tail
                    .char_indices()
                    .nth(PREFIX.len())
                    .map(|(index, _)| index)?;
                if confirmation_match_text(&tail[..end]) != PREFIX {
                    return None;
                }
                let (listed, _) = tail[end..].split_once('.')?;
                let names = listed.split(", ");
                names
                    .clone()
                    .all(|id| valid_id(&confirmation_match_text(id)))
                    .then(|| names.map(crate::pyfmt::py_lower).collect::<BTreeSet<_>>())
            })
            .peekable();
        if matches.peek().is_none() || matches.any(|listed| listed != names) {
            return Err(confirmation_rejected());
        }
    }
    let report = report_context(ctx);
    let result = prune_archives(&report, &ctx.repo_root, &ids, DEFAULT_TTL_DAYS, &options)
        .map_err(retention_refusal)?;
    Ok(done(
        if options.apply { "pruned" } else { "preview" },
        vec![("prune", result)],
    ))
}

/// Supply repeated, fixture-only forge replies to the ordinary step dispatcher.
#[doc(hidden)]
pub fn run_forge_fixture(
    args: Vec<std::ffi::OsString>,
    cwd: Option<&Path>,
    fixture: Value,
) -> crate::step_cli::StepOutcome {
    struct Fixture(Value);

    impl crate::forge::GhRunner for Fixture {
        fn run(
            &self,
            argv: &[Value],
            _: crate::git::Timeout,
        ) -> Result<String, crate::wferr::Error> {
            let (response, failure) = match argv[1].as_str() {
                Some("pr") => ("stdout", "fails"),
                Some("repo") => ("owner_stdout", "owner_fails"),
                _ => panic!("unexpected fixture query"),
            };
            if let Some(message) = self.0[failure].as_str() {
                let class = self.0["fails_class"]
                    .as_str()
                    .unwrap_or("ForgeUnavailableError");
                return Err(crate::wferr::Error::workflow(class, message));
            }
            Ok(self.0[response]
                .as_str()
                .or_else(|| self.0["stdout"].as_str())
                .expect("canned response")
                .to_owned())
        }
    }

    let git = crate::git::SystemGit::default();
    let temp = crate::temp::SystemTempRoot;
    let cache = crate::gate_policy_history::GpCache::new();
    let forge = Forge {
        git: &git,
        temp: &temp,
        environ: &SystemEnviron,
    };
    let run = Fixture(fixture["run"].clone());
    let resolve = |_: &Path| {
        Ok(crate::forge::GhLocation {
            path: fixture["resolve"]["path"]
                .as_str()
                .expect("canned path")
                .to_owned(),
            sha256: fixture["resolve"]["sha256"]
                .as_str()
                .expect("canned digest")
                .to_owned(),
        })
    };
    crate::step_cli::run_with_acceptance_forge(
        &crate::step_cli::StepSeams {
            git: &git,
            temp: &temp,
            clock: &crate::clock::SystemClock,
            cache: &cache,
        },
        args,
        cwd,
        Some(PrForge {
            forge: &forge,
            run: &run,
            resolve: Some(&resolve),
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::code_shown;

    #[test]
    fn a_refused_archive_preview_names_whose_the_archive_is() {
        let shown = |archive: Option<&str>, remove: Option<&str>| {
            code_shown(archive.map(str::to_owned), remove.map(str::to_owned))
        };
        for owner in ["archive_foreign", "archive_unproven"] {
            assert_eq!(shown(Some("already_archived"), Some(owner)).unwrap(), owner);
        }
        let both = shown(Some("already_archived"), Some("archive_mismatch"));
        assert_eq!(both.unwrap(), "already_archived");
        assert_eq!(shown(None, Some("zstd_missing")).unwrap(), "zstd_missing");
    }
}
