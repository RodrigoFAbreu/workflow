//! The parity-harness operations of slice 5j (the config transforms, the registry and mapping
//! generators and the artifact-declaration template of `workflow_state.py`): the
//! `pure_state.<function>` ops of `workflow-core-parity-shim`, dispatched from `pure_state_ops7`.
//! Arguments and frames follow the earlier slices.
//!
//! Every function that answers a dict has a second op, `pure_state.ordered_<function>`, that answers
//! `json.dumps(result, indent=2)` as a `str`: the plain frame sorts the keys, this one shows the
//! order Python built them in (the Python wrappers `ps8_ordered_*` do the same).
//!
//! `repo_root` arrives as a string (a path relative to the case's working tree, or `null`); any
//! other JSON value is a root `Path()` cannot be built from. `block_import` stands for the
//! `ImportError` of `import workflow_backlog` (the wrapper blocks the module in `sys.modules`): the
//! Rust functions cannot fail that import, so these ops raise its error themselves, where Python
//! reaches the import.

use serde_json::Value;

use crate::errors::WorkflowError;
use crate::fingerprint_ops::Frame;
use crate::pure_state::{declarations as decl, generators as generate};
use crate::pure_state_ops::{outcome, str_frame, BadArgs, Call};
use crate::pure_state_ops4::value_frame;
use crate::pyfmt::dumps::dumps_indent2;

/// The text of the `ImportError` Python raises for a module that `sys.modules` maps to `None`.
const HALTED: &str = "import of workflow_backlog halted; None in sys.modules";

fn answer(ordered: bool, result: Result<Value, WorkflowError>) -> Frame {
    if ordered {
        outcome(result.and_then(|v| dumps_indent2(&v)), str_frame)
    } else {
        outcome(result, |v| value_frame(&v))
    }
}

/// The version argument of the two config transforms: `"2.1"` when absent.
fn version_of(c: &Call) -> Value {
    c.get(Some(1), "target_version")
        .cloned()
        .unwrap_or_else(|| Value::String("2.1".to_owned()))
}

fn blocked_import(c: &Call) -> Result<Option<&'static str>, BadArgs> {
    match c.get(None, "block_import") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => Ok(None),
        Some(Value::Bool(true)) => Ok(Some(HALTED)),
        Some(_) => Err("argument block_import must be a boolean".to_owned()),
    }
}

/// Run the op `pure_state.<name>` of this slice, or hand it on to `pure_state_ops9`.
pub(crate) fn call(full_name: &str, c: &Call) -> Result<Option<Frame>, BadArgs> {
    let (ordered, name) = match full_name.strip_prefix("ordered_") {
        Some(rest) => (true, rest),
        None => (false, full_name),
    };
    let (a0, a1, a2) = (Some(0), Some(1), Some(2));
    let frame = match name {
        "build_activated_config" => answer(
            ordered,
            generate::build_activated_config(c.value(a0, "config")?, &version_of(c)),
        ),
        "build_rolled_back_config" => answer(
            ordered,
            generate::build_rolled_back_config(c.value(a0, "config")?, &version_of(c)),
        ),
        "render_registry_markdown" if !ordered => outcome(
            generate::render_registry_markdown(c.value(a0, "registry")?),
            str_frame,
        ),
        "generate_registry" => answer(
            ordered,
            generate::generate_registry(
                c.value(a0, "work_item_id")?,
                c.value(a1, "plan_revision")?,
                c.value(a2, "checkpoints")?,
            ),
        ),
        "generate_mapping" => answer(
            ordered,
            generate::generate_mapping(
                c.value(a0, "work_item_id")?,
                c.value(a1, "requirements")?,
                c.value(None, "registry")?,
            ),
        ),
        "_implementation_stage_default" => answer(
            ordered,
            decl::implementation_stage_default(
                c.value(a0, "work_item_type")?,
                c.value(a1, "own_artifacts_path")?,
                c.value(a2, "plan_path")?,
                c.value(Some(3), "registry_path")?,
                c.value(Some(4), "mapping_path")?,
            ),
        ),
        "_classify_declared_backlog" => {
            let root = c.value(a1, "repo_root")?;
            let declarations = c.value(a0, "declarations")?.clone();
            // the import is the function's first step
            let result = match blocked_import(c)? {
                Some(exc) => Err(decl::backlog_script_unavailable(exc)),
                None => decl::classify_declared_backlog(
                    declarations,
                    root.as_str().map(std::path::Path::new),
                ),
            };
            answer(ordered, result)
        }
        "generate_artifacts_declarations" => {
            let (id, plan) = (c.value(a0, "work_item_id")?, c.value(a1, "plan_path")?);
            let (registry, mapping) = (
                c.value(a2, "registry_path")?,
                c.value(Some(3), "mapping_path")?,
            );
            let work_item_type = c.value(None, "work_item_type")?;
            let generate = |repo_root| {
                decl::generate_artifacts_declarations(
                    id,
                    plan,
                    registry,
                    mapping,
                    work_item_type,
                    repo_root,
                )
            };
            let repo_root = c.get(None, "repo_root").filter(|v| !v.is_null());
            // the import runs last, in `_classify_declared_backlog`, and only for a `repo_root`:
            // the template is built (or refused) first
            let result = match (blocked_import(c)?, repo_root) {
                (Some(exc), Some(_)) => {
                    generate(None).and_then(|_| Err(decl::backlog_script_unavailable(exc)))
                }
                _ => generate(repo_root),
            };
            answer(ordered, result)
        }
        // the unstripped name: ops9 strips its own prefix, and a stripped name would answer twice
        _ => return crate::pure_state_ops9::call(full_name, c),
    };
    Ok(Some(frame))
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Map};

    use crate::pure_state_ops::call;

    /// A name that carries the `ordered_` prefix reaches `pure_state_ops9` unstripped, so the
    /// ops of slice 5k do not answer to `pure_state.ordered_<op>`: the dispatcher refuses them
    /// as it refuses any unknown op.
    #[test]
    fn ordered_prefix_is_not_an_alias_of_a_later_slice_op() {
        let kwargs = Map::new();
        let args = [json!([{"snap": true}])];
        assert!(call("pure_state._primitive_held", &args, &kwargs).is_ok());
        for op in [
            "ordered__primitive_held",
            "ordered_transition_checkpoint_in_progress",
            "ordered_complete_checkpoint",
            "ordered_enter_self_reviewing_implementation",
            "ordered_migrate_plan_review_stage_keys",
            "ordered_retire_legacy_work_item",
            "ordered_import_legacy_work_item",
            "no_such_op",
        ] {
            let full = format!("pure_state.{op}");
            let err = call(&full, &args, &kwargs).err();
            assert_eq!(err, Some(format!("unknown op {full}")), "{op}");
        }
    }
}
