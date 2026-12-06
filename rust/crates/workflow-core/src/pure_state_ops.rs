//! The parity-harness operations of the pure state helpers (`pure_state.<function>` ops of
//! `workflow-core-parity-shim`, slice 3c-1). Each op takes the JSON `args`/`kwargs` of the Python
//! call, calls the ported function and answers a harness frame: `#json`, `#str` or
//! `#exception`. Path arguments travel as strings, bytes as Latin-1 strings (the Python wrappers
//! in `rust/parity/adapters/parity_wrappers.py` do the same).

use std::path::Path;

use serde_json::{json, Map, Value};

use crate::errors::{is_workflow_class, WorkflowError};
use crate::fingerprint_ops::{json_frame_or_refusal, Frame};
use crate::pure_state::{
    bundle_generation as bg, config, confirmation, literals, paths, registry, verifier, views,
};

pub(crate) type BadArgs = String;

/// The `#json` frame of `v`, or the writer's exception frame for a value it refuses (see
/// [`crate::fingerprint_ops::json_frame_or_refusal`]).
pub(crate) fn json_frame(v: &Value) -> Frame {
    json_frame_or_refusal(v)
}

pub(crate) fn str_frame(s: impl Into<String>) -> Frame {
    Frame {
        tag: "str",
        payload: s.into().into_bytes(),
    }
}

pub(crate) fn outcome<T>(r: Result<T, WorkflowError>, ok: impl FnOnce(T) -> Frame) -> Frame {
    match r {
        Ok(v) => ok(v),
        Err(e) => Frame {
            tag: "exception",
            payload: e.frame_text().into_bytes(),
        },
    }
}

pub(crate) fn null_frame(r: Result<(), WorkflowError>) -> Frame {
    outcome(r, |()| json_frame(&Value::Null))
}

pub(crate) struct Call<'a> {
    pub(crate) args: &'a [Value],
    pub(crate) kwargs: &'a Map<String, Value>,
}

impl<'a> Call<'a> {
    pub(crate) fn get(&self, index: Option<usize>, name: &str) -> Option<&'a Value> {
        self.kwargs
            .get(name)
            .or_else(|| index.and_then(|i| self.args.get(i)))
    }

    pub(crate) fn value(&self, index: Option<usize>, name: &str) -> Result<&'a Value, BadArgs> {
        self.get(index, name)
            .ok_or_else(|| format!("missing argument {name}"))
    }

    pub(crate) fn string(&self, index: Option<usize>, name: &str) -> Result<&'a str, BadArgs> {
        self.value(index, name)?
            .as_str()
            .ok_or_else(|| format!("argument {name} must be a string"))
    }

    /// A path argument with a default: absent or `null` is the default.
    pub(crate) fn path_or(
        &self,
        index: Option<usize>,
        name: &str,
        default: &'static Path,
    ) -> Result<&'a Path, BadArgs>
    where
        'static: 'a,
    {
        match self.get(index, name) {
            None | Some(Value::Null) => Ok(default),
            Some(Value::String(s)) => Ok(Path::new(s)),
            Some(_) => Err(format!("argument {name} must be a string or null")),
        }
    }

    pub(crate) fn bytes(&self, index: Option<usize>, name: &str) -> Result<Vec<u8>, BadArgs> {
        self.string(index, name)?
            .chars()
            .map(|c| {
                u8::try_from(c as u32)
                    .map_err(|_| "a bytes argument holds a character above U+00FF".to_string())
            })
            .collect()
    }
}

pub(crate) fn strings_json(items: impl IntoIterator<Item = impl Into<String>>) -> Value {
    Value::Array(items.into_iter().map(|s| json!(s.into())).collect())
}

/// Run the op `pure_state.<name>`; `Ok(None)` when the name is not one of this layer's ops.
pub fn call(
    op: &str,
    args: &[Value],
    kwargs: &Map<String, Value>,
) -> Result<Option<Frame>, BadArgs> {
    let Some(name) = op.strip_prefix("pure_state.") else {
        return Ok(None);
    };
    let c = Call { args, kwargs };
    let (a0, a1, a2) = (Some(0), Some(1), Some(2));
    let frame = match name {
        "_ambiguous_trailer_recovery_hint" => str_frame(literals::ambiguous_trailer_recovery_hint(
            c.value(a0, "trailer_key")?,
        )),
        "_build_verifier_driver" => str_frame(verifier::build_verifier_driver(
            c.string(a0, "scratch_dir")?,
            c.value(a1, "entry_module")?,
            c.value(a2, "conformance_name")?,
            c.string(Some(3), "repo_root")?,
            c.value(Some(4), "commit")?,
            c.value(Some(5), "module_names")?,
        )),
        "_bundle_generation_record_role" => outcome(
            bg::bundle_generation_record_role(c.value(a0, "trailers")?),
            |r| r.map_or_else(|| json_frame(&Value::Null), str_frame),
        ),
        "_census_module_names" => outcome(
            verifier::census_module_names(c.value(a0, "census")?),
            |names| json_frame(&strings_json(names)),
        ),
        "_close_plan_approval_owner_progress" => {
            null_frame(paths::close_plan_approval_owner_progress(
                Path::new(c.string(a0, "repo_root")?),
                c.string(a1, "owner_token")?,
            ))
        }
        "_git_blob_sha1" => str_frame(verifier::git_blob_sha1(&c.bytes(a0, "data")?)),
        "_item_view" => outcome(
            views::item_view(
                Some(c.value(a0, "state")?).filter(|v| !v.is_null()),
                c.value(a1, "work_item_id")?,
                &crate::pyfmt::py_str_value(c.value(a2, "where")?),
            ),
            |v| json_frame(&v.map_or(Value::Null, |v| v.to_value())),
        ),
        "_journal_holds_token" => outcome(
            views::journal_holds_token(c.string(a0, "worktree_root")?, c.value(a1, "token")?),
            |b| json_frame(&json!(b)),
        ),
        "_module_candidate_paths" => outcome(
            verifier::module_candidate_paths(
                c.value(a0, "source_root")?,
                c.value(a1, "dotted_name")?,
            ),
            |p| json_frame(&strings_json(p)),
        ),
        "_parse_review_subject_declarations" => outcome(
            verifier::parse_review_subject_declarations(c.value(a0, "text")?),
            |d| json_frame(&strings_json(d)),
        ),
        "_parse_state_writer_declarations" => outcome(
            verifier::parse_state_writer_declarations(c.value(a0, "text")?),
            |d| json_frame(&strings_json(d)),
        ),
        "_parse_state_bytes" => outcome(
            views::parse_state_bytes(&c.bytes(a0, "raw")?, c.string(a1, "where")?),
            |v| json_frame(&v),
        ),
        "_plain_command_state" => outcome(
            views::plain_command_state(
                Path::new(c.string(a0, "repo_root")?),
                c.value(a1, "work_item_id")?,
            ),
            |v| json_frame(&v),
        ),
        "_require_state_revision_step" => {
            let error = c.string(Some(3), "error")?;
            if !is_workflow_class(error) {
                return Err(format!("{error} is not a workflow exception class"));
            }
            null_frame(views::require_state_revision_step(
                c.value(a0, "commit")?,
                c.value(a1, "before_item")?,
                c.value(a2, "after_item")?,
                error,
            ))
        }
        "_validate_claim" => outcome(
            views::validate_claim(
                Path::new(c.string(a0, "path")?),
                c.value(a1, "data")?,
                c.value(a2, "work_item_id")?,
            ),
            json_frame,
        ),
        "_worktree_item_view" => outcome(
            views::worktree_item_view(c.string(a0, "worktree_root")?, c.value(a1, "work_item_id")?),
            |v| json_frame(&v.map_or(Value::Null, |v| v.to_value())),
        ),
        "bundle_generation_recovered_role_legal_committed_phases" => {
            let mut phases = bg::bundle_generation_recovered_role_legal_committed_phases(
                c.value(a0, "governing_workflow_version")?,
            )
            .to_vec();
            phases.sort_unstable();
            json_frame(&strings_json(phases))
        }
        "bundle_generation_target_phase" => outcome(
            bg::bundle_generation_target_phase(
                c.value(a0, "stage")?,
                c.value(a1, "governing_workflow_version")?,
            ),
            str_frame,
        ),
        "close_plan_approval_journal" => null_frame(paths::close_plan_approval_journal(
            Path::new(c.string(a0, "repo_root")?),
            c.path_or(a1, "path", paths::default_journal_path())?,
        )),
        "default_config" => json_frame(&config::default_config()),
        "gap_observation_id" => outcome(
            literals::gap_observation_id(c.value(a0, "evidence")?),
            str_frame,
        ),
        "identity_document_lock_path" => str_frame(crate::pyfmt::os::path_text(
            &paths::identity_document_lock_path(
                Path::new(c.string(a0, "repo_root")?),
                c.path_or(a1, "path", paths::default_identity_lock_path())?,
            ),
        )),
        "identity_reference_gap_authorization_literal" => outcome(
            literals::identity_reference_gap_authorization_literal(
                c.value(a0, "work_item_id")?,
                Some(c.value(a1, "checkpoint_id")?).filter(|v| !v.is_null()),
                c.value(a2, "evidence")?,
            ),
            str_frame,
        ),
        "ledger_status_path_for_work_item" => outcome(
            paths::ledger_status_path_for_work_item(c.value(a0, "work_item_id")?),
            |p| str_frame(crate::pyfmt::os::path_text(&p)),
        ),
        "plan_approval_journal_path" => str_frame(crate::pyfmt::os::path_text(
            &paths::plan_approval_journal_path(
                Path::new(c.string(a0, "repo_root")?),
                c.path_or(a1, "path", paths::default_journal_path())?,
            ),
        )),
        "validate_config" => null_frame(config::validate_config(c.value(a0, "config")?)),
        "validate_user_only_confirmation" => {
            null_frame(confirmation::validate_user_only_confirmation(
                c.value(a0, "text")?,
                c.value(None, "work_item_id")?,
                c.value(None, "stage")?,
            ))
        }
        "wf8c_evidence_path_for_work_item" => outcome(
            paths::wf8c_evidence_path_for_work_item(c.value(a0, "work_item_id")?),
            |p| str_frame(crate::pyfmt::os::path_text(&p)),
        ),
        "_validate_witness" => outcome(
            views::validate_witness(
                Path::new(c.string(a0, "path")?),
                c.value(a1, "data")?,
                c.value(a2, "work_item_id")?,
            ),
            json_frame,
        ),
        "claim_reference" => outcome(literals::claim_reference(c.value(a0, "claim")?), str_frame),
        "guard_clearance_authorization_literal" => outcome(
            literals::guard_clearance_authorization_literal(c.value(a0, "evidence")?),
            str_frame,
        ),
        "guard_release_authorization_literal" => outcome(
            literals::guard_release_authorization_literal(c.value(a0, "guard")?),
            str_frame,
        ),
        "validate_registry_mapping_coverage" => {
            null_frame(registry::validate_registry_mapping_coverage(
                c.value(a0, "registry")?,
                c.value(a1, "mapping")?,
            ))
        }
        "validate_registry_topological_order" => null_frame(
            registry::validate_registry_topological_order(c.value(a0, "registry")?),
        ),
        _ => match crate::pure_state_ops2::call(name, &c)? {
            Some(frame) => frame,
            None => return Err(format!("unknown op {op}")),
        },
    };
    Ok(Some(frame))
}
