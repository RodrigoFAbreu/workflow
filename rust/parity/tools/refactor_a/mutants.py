"""Refactor A's mutants: (name, path under rust/, old text, new text). Each old text occurs exactly
once in its file. The sites: the two readers that now mark a refusal of the parity domain
(state_io::loads_raw, reconciliation::read_json_from_working_tree) and the one `ctx.fb()` accessor
(Context::fb, feedback_text)."""
SI = "crates/workflow-core/src/state_io.rs"
RC = "crates/workflow-core/src/pure_state/reconciliation.rs"
FB = "crates/workflow-core/src/protocol_rows_p5c.rs"
LOADS = "Err(LoadsBytesError::Loads(e)) => Err(LoadFail::Other(WorkflowError::from_loads_error(&e))),"
RECON = "Err(other) => Err(WorkflowError::from_loads_error(&other)),"
ENOENT = "Err(ReadTextFail::Os(f)) if f.err.raw_os_error() == Some(2) => Ok(None),"
MUTANTS = [
    # loads_raw
    ("loads-raw-unmarked", SI, LOADS,
     "Err(LoadsBytesError::Loads(e)) => Err(LoadFail::Other(WorkflowError::builtin(e.class_name(), e.message().to_owned()))),"),
    ("loads-raw-mark-every-valueerror", SI, LOADS,
     "Err(LoadsBytesError::Loads(e)) => Err(LoadFail::Other(WorkflowError::domain_refusal(\"\", e.message().to_owned()))),"),
    ("loads-raw-refusal-caught-as-decode", SI, LOADS,
     "Err(LoadsBytesError::Loads(e)) => Err(LoadFail::Decode(e.message().to_owned())),"),
    ("loads-raw-refusal-text-changed", SI, LOADS,
     "Err(LoadsBytesError::Loads(e)) => Err(LoadFail::Other(WorkflowError::from_loads_error(&match e { LoadsError::OutOfDomain(m) => LoadsError::OutOfDomain(m + \"!\"), o => o }))),"),
    # read_json_from_working_tree
    ("recon-unmarked", RC, RECON,
     "Err(other) => Err(WorkflowError::builtin(other.class_name(), other.message().to_string())),"),
    ("recon-mark-every-valueerror", RC, RECON,
     "Err(other) => Err(WorkflowError::domain_refusal(\"\", other.message().to_string())),"),
    ("recon-refusal-is-empty", RC, RECON,
     "Err(LoadsError::OutOfDomain(_)) => Ok(Value::Object(Map::new())), Err(other) => Err(WorkflowError::from_loads_error(&other)),"),
    ("recon-refusal-text-changed", RC, RECON,
     "Err(other) => Err(WorkflowError::from_loads_error(&match other { LoadsError::OutOfDomain(m) => LoadsError::OutOfDomain(m + \"!\"), o => o })),"),
    # the fb accessor
    ("fb-enoent-at-open-only", FB, ENOENT,
     "Err(ReadTextFail::Os(f)) if f.at_open && f.err.raw_os_error() == Some(2) => Ok(None),"),
    ("fb-enoent-raised", FB, ENOENT,
     "Err(ReadTextFail::Os(f)) if f.err.raw_os_error() == Some(-2) => Ok(None),"),
    ("fb-any-oserror-absent", FB, ENOENT,
     "Err(ReadTextFail::Os(_)) => Ok(None),"),
    ("fb-eacces-absent", FB, ENOENT,
     "Err(ReadTextFail::Os(f)) if matches!(f.err.raw_os_error(), Some(2) | Some(13)) => Ok(None),"),
    ("fb-none-id-empty", FB, "let id = ctx.resolver_id()?;",
     "let id = ctx.work_item_id.as_deref().unwrap_or_default();"),
]
