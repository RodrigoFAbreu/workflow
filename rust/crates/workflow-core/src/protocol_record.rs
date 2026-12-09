//! Slice P7 of the protocol port: `record-external-result` of `workflow_protocol.py` (Workflow
//! 2.29.22), wired to the native writers.
//!
//! - `_record_evidence` (workflow_protocol.py:2688): `functional_evidence` and
//!   `pr_review_result`, through the gate-evidence recorders of slice R1
//!   ([`crate::gate_evidence_recorders`]);
//! - `record_external_result` (:2711): the verdict kinds, through the manual verdict ingest of
//!   step 5g part 3 ([`crate::git_transitions_5g3::ingest_manual_review_verdict`]), with the
//!   ingest's refusals of `_NOT_APPLICABLE_INGEST_REFUSALS` (:2654) answered `not_applicable`;
//! - `op_record_external_result` (:2745): the input file read (`Path(args.input).read_text()`).
//!
//! `_check_result_kind` (:2668) and `_evidence_input` (:2676) are slice P2's
//! ([`crate::protocol_helpers`]). The plan of step 6 ran this write path against canned answers
//! until slice P9; every callee was ported first, so the production wiring is native here and P9
//! has nothing to switch for this operation.
//!
//! The arguments are those the operation passes: `kind` and `work_item_id` are decoded values
//! (`_check_result_kind` and `work_item_of` judge them), the input text is a `str` (it comes from
//! `read_text`) and `run_ref` is a `str` or `None` (the `--run-ref` flag).

use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::clock::Clock;
use crate::errors::is_a;
use crate::forge::{Environ, Forge};
use crate::gate_evidence_recorders::{record_functional_evidence, record_pr_fact};
use crate::gate_policy::GatePolicy;
use crate::gate_policy_history::{Gp, GpCache};
use crate::git::GitRunner;
use crate::git_transitions_5g3::{ingest_manual_review_verdict, IngestRequest, IngestSeams};
use crate::ids::IdSource;
use crate::protocol_catalogue::NOT_APPLICABLE_INGEST_REFUSALS;
use crate::protocol_constants as k;
use crate::protocol_helpers::{
    basis, check_result_kind, evidence_input, utc_now, work_item_of, ProtocolError, Raised,
};
use crate::protocol_verify::{load_valid_state, read_state_and_config};
use crate::pure_state::review_bundles::{ReviewIo, WorktreeContent};
use crate::pyconst::Lit;
use crate::pyfmt::conv::py_getitem;
use crate::pyfmt::os::{read_text, ReadTextFail};
use crate::pyfmt::{py_path_str, py_repr_str, py_repr_value};
use crate::temp::TempRoot;
use crate::wferr::Error;

/// The seams the write path reaches: git (the state read, the guards, the forge's `origin`, the
/// basis), the temp root (the state transactions, the feedback file), the ids of the stage
/// baseline's staging names, the clock of `_utc_now` and the environment the forge reads.
#[derive(Clone, Copy)]
pub struct RecordSeams<'a> {
    pub git: &'a dyn GitRunner,
    pub temp: &'a dyn TempRoot,
    pub ids: &'a dyn IdSource,
    pub clock: &'a dyn Clock,
    pub environ: &'a dyn Environ,
}

fn key(name: &str) -> Value {
    Value::String(name.to_owned())
}

/// `outcome[name]` of a recorder's or the ingest's returned dict.
fn item(outcome: &Value, name: &str) -> Result<Value, Raised> {
    Ok(py_getitem(outcome, &key(name))?)
}

/// `isinstance(exc, _NOT_APPLICABLE_INGEST_REFUSALS)`.
fn is_not_applicable_refusal(exc: &Error) -> bool {
    NOT_APPLICABLE_INGEST_REFUSALS
        .iter()
        .any(|class| is_a(exc.class_name(), class))
}

/// `result["basis"] = basis(repo_root, state, work_item_id)` after the state is read again
/// (`read_state_and_config`, a shared-lock read of what the write left).
fn with_basis(
    s: RecordSeams<'_>,
    repo_root: &Path,
    work_item_id: &Value,
    mut result: Map<String, Value>,
) -> Result<Value, Raised> {
    let (state, _config) = read_state_and_config(repo_root)?;
    result.insert(
        "basis".to_owned(),
        basis(s.git, repo_root, &state, work_item_id)?,
    );
    Ok(Value::Object(result))
}

/// `_record_evidence(repo_root, work_item_id, kind, text, run_ref)` (workflow_protocol.py:2688):
/// the input's JSON object, then `record_functional_evidence` (`{stage: "functional", flow_id,
/// identity}`) or, with `run_ref` merged in when the payload's own `run_ref` is `None` (absent or
/// `null`), `record_pr_fact` (`{stage: "pr_review", slot, fact_id}`), plus the `basis`. A forge
/// error (`ForgeError` or a subclass) is `refused`, its class and text in the message; any other
/// exception (`EvidenceRefusedError` included) propagates.
pub fn record_evidence(
    s: RecordSeams<'_>,
    repo_root: &Path,
    work_item_id: &Value,
    kind: &str,
    text: &str,
    run_ref: Option<&str>,
) -> Result<Value, Raised> {
    let mut payload = evidence_input(kind, &Value::String(text.to_owned()))?;
    let now = Value::String(utc_now(s.clock));
    let cache = GpCache::new();
    let cx = Gp::new(s.git, &cache);
    let outcome = if kind == "functional_evidence" {
        record_functional_evidence(cx, s.temp, repo_root, work_item_id, &payload, &now)
    } else {
        if let (Some(run_ref), Value::Object(map)) = (run_ref, &mut payload) {
            if map.get("run_ref").is_none_or(Value::is_null) {
                map.insert("run_ref".to_owned(), Value::String(run_ref.to_owned()));
            }
        }
        let forge = Forge {
            git: s.git,
            temp: s.temp,
            environ: s.environ,
        };
        record_pr_fact(
            cx,
            &forge,
            s.temp,
            repo_root,
            work_item_id,
            &payload,
            &now,
            &Value::Null,
        )
    };
    let outcome = outcome.map_err(|exc| -> Raised {
        if is_a(exc.class_name(), "ForgeError") {
            let message = format!("{}: {}", exc.class_name(), exc.message());
            ProtocolError::new("refused", message, Some(exc)).into()
        } else {
            exc.into()
        }
    })?;
    let mut result = Map::new();
    if kind == "functional_evidence" {
        result.insert("stage".to_owned(), key("functional"));
        result.insert("flow_id".to_owned(), item(&outcome, "flow_id")?);
        result.insert("identity".to_owned(), item(&outcome, "identity")?);
    } else {
        result.insert("stage".to_owned(), key("pr_review"));
        result.insert("slot".to_owned(), item(&outcome, "slot")?);
        let fact = item(&outcome, "fact")?;
        result.insert("fact_id".to_owned(), item(&fact, "fact_id")?);
    }
    with_basis(s, repo_root, work_item_id, result)
}

/// `record_external_result(repo_root, work_item_id, kind, verdict_text, run_ref=None)`
/// (workflow_protocol.py:2711): the kind's check, the work item of the valid state, the
/// governing-version check (`not_applicable` outside `SUPPORTED_GOVERNING_VERSIONS`), then the
/// evidence kinds through [`record_evidence`] and the verdict kinds through
/// `ingest_manual_review_verdict(stage=EXTERNAL_RESULT_KIND_STAGES[kind], two_stage_only=False)`.
/// A refusal of `_NOT_APPLICABLE_INGEST_REFUSALS` is `not_applicable` with the refusal as its
/// native; any other exception propagates. The result is the ingest's `stage`, `verdict`,
/// `review_content_id`, `round`, `bundle_id` and `advisory`, plus the `basis`. The ingest's
/// warning goes to `stderr`.
pub fn record_external_result(
    s: RecordSeams<'_>,
    stderr: &mut dyn Write,
    repo_root: &Path,
    work_item_id: &Value,
    kind: &Value,
    verdict_text: &str,
    run_ref: Option<&str>,
) -> Result<Value, Raised> {
    check_result_kind(kind)?;
    let state = load_valid_state(s.git, repo_root)?;
    let work_item = work_item_of(&state, work_item_id)?;
    let version = match &work_item {
        Value::Object(map) => map
            .get("governing_workflow_version")
            .cloned()
            .unwrap_or(Value::Null),
        _ => unreachable!("a valid state's work item is a dict"),
    };
    let supported = version
        .as_str()
        .is_some_and(|v| k::SUPPORTED_GOVERNING_VERSIONS.contains(&v));
    if !supported {
        let mut sorted: Vec<&str> = k::SUPPORTED_GOVERNING_VERSIONS.to_vec();
        sorted.sort_unstable();
        let listed: Vec<String> = sorted.iter().map(|v| py_repr_str(v)).collect();
        return Err(ProtocolError::new(
            "not_applicable",
            format!(
                "{}'s governing_workflow_version {} is not one of [{}]",
                id_text(work_item_id),
                py_repr_value(&version),
                listed.join(", ")
            ),
            None,
        )
        .into());
    }
    // `_check_result_kind` admitted it: one of the four `str` keys.
    let kind = kind.as_str().expect("a checked kind is a str");
    // `work_item_of` found it among the state's (JSON, so `str`) keys.
    let id = work_item_id
        .as_str()
        .expect("a found work item id is a str");
    if !k::VERDICT_RESULT_KINDS.contains(&kind) {
        return record_evidence(s, repo_root, work_item_id, kind, verdict_text, run_ref);
    }
    let stage = kind_stage(kind);
    let now = utc_now(s.clock);
    let content = WorktreeContent { git: s.git };
    let io = ReviewIo {
        content: &content,
        temp: s.temp,
    };
    let policy = GatePolicy::new(s.git);
    let seams = IngestSeams {
        git: s.git,
        temp: s.temp,
        ids: s.ids,
        io: &io,
        policy: &policy,
    };
    let request = IngestRequest {
        work_item_id: id,
        stage,
        verdict_text,
        now: &now,
        two_stage_only: false,
        run_ref,
    };
    let outcome =
        ingest_manual_review_verdict(seams, stderr, repo_root, request).map_err(|exc| {
            if is_not_applicable_refusal(&exc) {
                let message = exc.message();
                Raised::from(ProtocolError::new("not_applicable", message, Some(exc)))
            } else {
                Raised::from(exc)
            }
        })?;
    let mut result = Map::new();
    for name in [
        "stage",
        "verdict",
        "review_content_id",
        "round",
        "bundle_id",
        "advisory",
    ] {
        result.insert(name.to_owned(), item(&outcome, name)?);
    }
    with_basis(s, repo_root, work_item_id, result)
}

/// `EXTERNAL_RESULT_KIND_STAGES[kind]`.
fn kind_stage(kind: &str) -> &'static str {
    let Lit::Map(entries) = k::EXTERNAL_RESULT_KIND_STAGES else {
        unreachable!("EXTERNAL_RESULT_KIND_STAGES is a dict")
    };
    entries
        .iter()
        .find_map(|(key, stage)| match (key, stage) {
            (Lit::Str(name), Lit::Str(stage)) if *name == kind => Some(*stage),
            _ => None,
        })
        .expect("a checked kind is a key")
}

/// `f"{work_item_id}..."`: `str()` of the id (a found id is a `str`).
fn id_text(work_item_id: &Value) -> String {
    match work_item_id {
        Value::String(s) => s.clone(),
        other => crate::pyfmt::py_str_value(other),
    }
}

/// `Path(args.input).read_text()` (strict UTF-8, universal newlines; a relative path is the
/// process's working directory's). An `OSError` or a `UnicodeDecodeError` is `invalid_request`
/// naming `repr(args.input)` and the exception's text; the `ValueError` of a NUL in the path is
/// not one of them and propagates.
pub fn read_input(input: &str) -> Result<String, Raised> {
    let path = PathBuf::from(py_path_str(input));
    let text = match read_text(&path) {
        Ok(text) => return Ok(text),
        Err(ReadTextFail::Os(fail)) => {
            let exc = fail.exception(&path);
            if exc.class() == "ValueError" {
                return Err(Error::Workflow(exc).into());
            }
            exc.message().to_owned()
        }
        Err(ReadTextFail::Decode(e)) => e.to_string(),
    };
    Err(ProtocolError::new(
        "invalid_request",
        format!("cannot read the input file {}: {text}", py_repr_str(input)),
        None,
    )
    .into())
}

/// `op_record_external_result(repo_root, args)` (workflow_protocol.py:2745): the kind's check
/// first (an unknown kind is refused before the file is read), the input file, then
/// [`record_external_result`] with `args.work_item`, `args.kind` and `args.run_ref`.
pub fn op_record_external_result(
    s: RecordSeams<'_>,
    stderr: &mut dyn Write,
    repo_root: &Path,
    work_item: &Value,
    kind: &Value,
    input: &str,
    run_ref: Option<&str>,
) -> Result<Value, Raised> {
    check_result_kind(kind)?;
    let verdict_text = read_input(input)?;
    record_external_result(
        s,
        stderr,
        repo_root,
        work_item,
        kind,
        &verdict_text,
        run_ref,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_not_applicable_refusals_match_by_class_and_subclass() {
        for class in NOT_APPLICABLE_INGEST_REFUSALS {
            assert!(is_not_applicable_refusal(&Error::workflow(class, "x")));
        }
        assert!(!is_not_applicable_refusal(&Error::workflow(
            "MalformedVerdictError",
            "x"
        )));
        assert!(!is_not_applicable_refusal(&Error::builtin("OSError", "x")));
    }

    #[test]
    fn an_unreadable_input_is_invalid_request_and_a_nul_is_not() {
        let missing = read_input("/nonexistent/p7-input").unwrap_err();
        assert_eq!(
            missing.message(),
            "cannot read the input file '/nonexistent/p7-input': [Errno 2] No such file or \
             directory: '/nonexistent/p7-input'"
        );
        assert!(matches!(missing, Raised::Protocol(ref p) if p.code == "invalid_request"));
        let empty = read_input("").unwrap_err();
        assert!(
            empty.message().ends_with("[Errno 21] Is a directory: '.'"),
            "{empty}"
        );
        let nul = read_input("a\0b").unwrap_err();
        assert_eq!(nul.class_name(), "ValueError");
    }
}
