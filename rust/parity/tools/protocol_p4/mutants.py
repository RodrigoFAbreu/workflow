"""(name, file, old, new) mutants of the slice P4 Rust sources: boundaries, falsy handling, type
checks, `&&`/`||`, check order, hashing, the path normalisation and the error texts."""
A = "rust/crates/workflow-core/src/protocol_artifact.rs"
OPS = "rust/crates/workflow-core/src/protocol_ops.rs"
M = [
 # id_text / the id validator
 ("id-validator-skipped", A, "        Some(s) => Ok(s),\n        None => Err(validate_work_item_id(work_item_id)", "        Some(s) => Ok(s),\n        None if work_item_id.is_null() => Ok(\"wi\"),\n        None => Err(validate_work_item_id(work_item_id)"),
 ("id-trimmed", A, "        Some(s) => Ok(s),", "        Some(s) => Ok(s.trim_end_matches('\\n')),"),
 # _feedback_file
 ("fb-name-dropped", A, "    Ok(py_join(&dir, Path::new(name)))", "    Ok(dir)"),
 ("fb-name-plain-join", A, "    Ok(py_join(&dir, Path::new(name)))", "    Ok(dir.join(name))"),
 ("fb-name-string-concat", A, "    Ok(py_join(&dir, Path::new(name)))", "    Ok(PathBuf::from(format!(\"{}/{}\", dir.display(), name)))"),
 ("fb-id-unvalidated-first", A, "    let dir = resolve_feedback_dir(repo_root, id_text(work_item_id)?)?;", "    let dir = resolve_feedback_dir(repo_root, work_item_id.as_str().unwrap_or(\"wi\"))?;"),
 ("fb-work-item-read", A, "    _work_item: &Value,\n) -> Result<PathBuf, Raised> {\n    let dir = resolve_feedback_dir", "    _work_item: &Value,\n) -> Result<PathBuf, Raised> {\n    py_get(_work_item, \"phase\")?;\n    let dir = resolve_feedback_dir"),
 # _review_bundle
 ("rb-phase-get-after-id", A, "    let phase = py_get(work_item, \"phase\")?.unwrap_or(&Value::Null);\n    let plan_stage = match py_key(phase, Hashing::SetElement)? {\n        PyKey::Str(s) => PLAN_STAGE_PHASES.contains(&s.as_str()),\n        _ => false,\n    };\n    let id = id_text(work_item_id)?;", "    let id = id_text(work_item_id)?;\n    let phase = py_get(work_item, \"phase\")?.unwrap_or(&Value::Null);\n    let plan_stage = match py_key(phase, Hashing::SetElement)? {\n        PyKey::Str(s) => PLAN_STAGE_PHASES.contains(&s.as_str()),\n        _ => false,\n    };"),
 ("rb-phase-unhashed", A, "    let plan_stage = match py_key(phase, Hashing::SetElement)? {\n        PyKey::Str(s) => PLAN_STAGE_PHASES.contains(&s.as_str()),\n        _ => false,\n    };", "    let plan_stage = match phase.as_str() {\n        Some(s) => PLAN_STAGE_PHASES.contains(&s),\n        None => false,\n    };"),
 ("rb-phase-hash-after-id", A, "    let phase = py_get(work_item, \"phase\")?.unwrap_or(&Value::Null);\n    let plan_stage = match py_key(phase, Hashing::SetElement)? {\n        PyKey::Str(s) => PLAN_STAGE_PHASES.contains(&s.as_str()),\n        _ => false,\n    };\n    let id = id_text(work_item_id)?;", "    let phase = py_get(work_item, \"phase\")?.unwrap_or(&Value::Null);\n    let id = id_text(work_item_id)?;\n    let plan_stage = match py_key(phase, Hashing::SetElement)? {\n        PyKey::Str(s) => PLAN_STAGE_PHASES.contains(&s.as_str()),\n        _ => false,\n    };"),
 ("rb-phase-trimmed", A, "PyKey::Str(s) => PLAN_STAGE_PHASES.contains(&s.as_str()),", "PyKey::Str(s) => PLAN_STAGE_PHASES.contains(&s.trim()),"),
 ("rb-phase-case-insensitive", A, "PyKey::Str(s) => PLAN_STAGE_PHASES.contains(&s.as_str()),", "PyKey::Str(s) => PLAN_STAGE_PHASES.contains(&s.to_uppercase().as_str()),"),
 ("rb-phase-prefix", A, "PyKey::Str(s) => PLAN_STAGE_PHASES.contains(&s.as_str()),", "PyKey::Str(s) => PLAN_STAGE_PHASES.iter().any(|p| s.starts_with(p)),"),
 ("rb-phase-planning-only", A, "PyKey::Str(s) => PLAN_STAGE_PHASES.contains(&s.as_str()),", "PyKey::Str(s) => s == \"PLANNING\","),
 ("rb-phase-drops-last", A, "PyKey::Str(s) => PLAN_STAGE_PHASES.contains(&s.as_str()),", "PyKey::Str(s) => PLAN_STAGE_PHASES[..PLAN_STAGE_PHASES.len() - 1].contains(&s.as_str()),"),
 ("rb-phase-drops-first", A, "PyKey::Str(s) => PLAN_STAGE_PHASES.contains(&s.as_str()),", "PyKey::Str(s) => PLAN_STAGE_PHASES[1..].contains(&s.as_str()),"),
 ("rb-phase-int-is-plan", A, "        _ => false,\n    };\n    let id = id_text", "        PyKey::Int(..) => true,\n        _ => false,\n    };\n    let id = id_text"),
 ("rb-phase-null-is-plan", A, "        _ => false,\n    };\n    let id = id_text", "        PyKey::Null => true,\n        _ => false,\n    };\n    let id = id_text"),
 ("rb-stage-inverted", A, "plan_stage.then_some(\"plan\")", "(!plan_stage).then_some(\"plan\")"),
 ("rb-stage-always-none", A, "plan_stage.then_some(\"plan\")", "None"),
 ("rb-stage-always-plan", A, "plan_stage.then_some(\"plan\")", "Some(\"plan\")"),
 ("rb-missing-phase-error", A, "let phase = py_get(work_item, \"phase\")?.unwrap_or(&Value::Null);", "let phase = py_get(work_item, \"phase\")?.unwrap_or(&Value::Bool(true));"),
 # _plan_review_inputs
 ("pri-wrong-dir", A, "Ok(PathBuf::from(resolve_plan_review_inputs_dir(id_text(\n        work_item_id,\n    )?)?))", "Ok(PathBuf::from(resolve_plan_review_inputs_dir(id_text(\n        work_item_id,\n    )?)?).join(\"x\"))"),
 ("pri-id-unvalidated", A, "Ok(PathBuf::from(resolve_plan_review_inputs_dir(id_text(\n        work_item_id,\n    )?)?))", "Ok(PathBuf::from(resolve_plan_review_inputs_dir(work_item_id.as_str().unwrap_or(\"wi\"))?))"),
 # _plan_document
 ("pd-empty-is-path", A, "Some(Value::String(s)) if !s.is_empty() => Some(", "Some(Value::String(s)) => Some("),
 ("pd-whitespace-is-empty", A, "Some(Value::String(s)) if !s.is_empty() => Some(", "Some(Value::String(s)) if !s.trim().is_empty() => Some("),
 ("pd-dot-is-empty", A, "Some(Value::String(s)) if !s.is_empty() => Some(", "Some(Value::String(s)) if !s.is_empty() && s != \".\" => Some("),
 ("pd-not-normalised", A, "Some(PathBuf::from(py_path_str(s)))", "Some(PathBuf::from(s))"),
 ("pd-non-str-stringified", A, "        _ => None,\n    })\n}\n\n/// `_functional_checklist`", "        Some(Value::Number(n)) => Some(PathBuf::from(n.to_string())),\n        _ => None,\n    })\n}\n\n/// `_functional_checklist`"),
 ("pd-true-is-path", A, "        _ => None,\n    })\n}\n\n/// `_functional_checklist`", "        Some(Value::Bool(true)) => Some(PathBuf::from(\"True\")),\n        _ => None,\n    })\n}\n\n/// `_functional_checklist`"),
 ("pd-null-is-empty-path", A, "        _ => None,\n    })\n}\n\n/// `_functional_checklist`", "        Some(Value::Null) => Some(PathBuf::from(\"\")),\n        _ => None,\n    })\n}\n\n/// `_functional_checklist`"),
 ("pd-work-item-lenient", A, "    Ok(match py_get(work_item, \"plan_path\")? {", "    Ok(match work_item.get(\"plan_path\") {"),
 ("pd-array-first", A, "        Some(Value::String(s)) if !s.is_empty() => Some(PathBuf::from(py_path_str(s))),", "        Some(Value::Array(a)) if !a.is_empty() => Some(PathBuf::from(\"x\")),\n        Some(Value::String(s)) if !s.is_empty() => Some(PathBuf::from(py_path_str(s))),"),
 # _functional_checklist
 ("fc-wrong-file", A, "Ok(PathBuf::from(py_path_str(c::FUNCTIONAL_CHECKLIST_PATH)))", "Ok(PathBuf::from(\"docs/ACTIVE_MILESTONE.md.\"))"),
 # dispatch
 ("kind-swap-feedback-names", A, "feedback_file(REVIEW_FEEDBACK_FILE, repo_root, work_item_id, work_item).map(Some)", "feedback_file(FUNCTIONAL_REVIEW_FILE, repo_root, work_item_id, work_item).map(Some)"),
 ("kind-swap-functional-names", A, "feedback_file(FUNCTIONAL_REVIEW_FILE, repo_root, work_item_id, work_item).map(Some)", "feedback_file(REVIEW_FEEDBACK_FILE, repo_root, work_item_id, work_item).map(Some)"),
 ("kind-bundle-is-inputs", A, "\"review_bundle\" => review_bundle(repo_root, work_item_id, work_item).map(Some),", "\"review_bundle\" => plan_review_inputs(repo_root, work_item_id, work_item).map(Some),"),
 ("kind-inputs-is-bundle", A, "\"plan_review_inputs\" => plan_review_inputs(repo_root, work_item_id, work_item).map(Some),", "\"plan_review_inputs\" => review_bundle(repo_root, work_item_id, work_item).map(Some),"),
 # op_resolve_artifact
 ("op-kind-unhashed", A, "    let known = match py_key(kind, Hashing::DictKey)? {\n        PyKey::Str(s) => ARTIFACT_KIND_NAMES.contains(&s.as_str()),\n        _ => false,\n    };", "    let known = match kind.as_str() {\n        Some(s) => ARTIFACT_KIND_NAMES.contains(&s),\n        None => false,\n    };"),
 ("op-kind-trimmed", A, "PyKey::Str(s) => ARTIFACT_KIND_NAMES.contains(&s.as_str()),", "PyKey::Str(s) => ARTIFACT_KIND_NAMES.contains(&s.trim()),"),
 ("op-kind-case-insensitive", A, "PyKey::Str(s) => ARTIFACT_KIND_NAMES.contains(&s.as_str()),", "PyKey::Str(s) => ARTIFACT_KIND_NAMES.contains(&s.to_lowercase().as_str()),"),
 ("op-kind-prefix", A, "PyKey::Str(s) => ARTIFACT_KIND_NAMES.contains(&s.as_str()),", "PyKey::Str(s) => ARTIFACT_KIND_NAMES.iter().any(|k| k.starts_with(s.as_str()) && !s.is_empty()),"),
 ("op-kind-empty-known", A, "PyKey::Str(s) => ARTIFACT_KIND_NAMES.contains(&s.as_str()),", "PyKey::Str(s) => s.is_empty() || ARTIFACT_KIND_NAMES.contains(&s.as_str()),"),
 ("op-kind-error-code", A, "            \"invalid_request\",\n            format!(\n                \"unknown artifact kind", "            \"unknown_kind\",\n            format!(\n                \"unknown artifact kind"),
 ("op-kind-error-unsorted", A, "        sorted.sort();\n", ""),
 ("op-kind-error-str-not-repr", A, "                py_repr_value(kind),\n                py_repr_list(&sorted)", "                crate::pyfmt::py_str_value(kind),\n                py_repr_list(&sorted)"),
 ("op-kind-error-no-semicolon", A, "unknown artifact kind {}; expected one of {}", "unknown artifact kind {}, expected one of {}"),
 ("op-kind-after-state", A, "    // `args.kind not in ARTIFACT_KINDS`: a dict, so the kind is hashed first.\n    let known", "    let state_first = load_valid_state(git, repo_root)?;\n    let known"),
 ("op-kind-error-has-native", A, "            None,\n        )\n        .into());\n    }\n    let kind_text", "            Some(crate::wferr::Error::Workflow(crate::errors::WorkflowError::new(\"X\", \"x\"))),\n        )\n        .into());\n    }\n    let kind_text"),
 ("op-state-not-validated", A, "    let state = load_valid_state(git, repo_root)?;", "    let state = crate::protocol_verify::read_state_and_config(repo_root)?.0;"),
 ("op-work-item-from-state-lenient", A, "    let work_item = work_item_of(&state, work_item_id)?;", "    let work_item = state.get(\"work_items\").and_then(|w| w.get(work_item_id.as_str().unwrap_or(\"\"))).cloned().unwrap_or(Value::Null);"),
 ("op-resolver-before-work-item", A, "    let work_item = work_item_of(&state, work_item_id)?;\n    let path = resolve_kind(kind_text, repo_root, work_item_id, &work_item)?;", "    let path = resolve_kind(kind_text, repo_root, work_item_id, &Value::Object(Map::new()))?;\n    let work_item = work_item_of(&state, work_item_id)?;"),
 ("op-exists-ignores-root", A, "                .is_some_and(|p| py_exists(&py_join(repo_root, p))),", "                .is_some_and(|p| py_exists(p)),"),
 ("op-exists-unfollowed", A, "                .is_some_and(|p| py_exists(&py_join(repo_root, p))),", "                .is_some_and(|p| std::fs::symlink_metadata(py_join(repo_root, p)).is_ok()),"),
 ("op-exists-file-only", A, "                .is_some_and(|p| py_exists(&py_join(repo_root, p))),", "                .is_some_and(|p| crate::pyfmt::os::py_is_file(&py_join(repo_root, p))),"),
 ("op-exists-dir-only", A, "                .is_some_and(|p| py_exists(&py_join(repo_root, p))),", "                .is_some_and(|p| crate::pyfmt::os::py_is_dir(&py_join(repo_root, p))),"),
 ("op-exists-always-for-none", A, "            path.as_deref()\n                .is_some_and(|p| py_exists(&py_join(repo_root, p))),", "            path.as_deref()\n                .map_or(true, |p| py_exists(&py_join(repo_root, p))),"),
 ("op-path-null-is-empty", A, "            .map_or(Value::Null, |p| Value::String(py_path_str_of(p))),", "            .map_or(Value::String(String::new()), |p| Value::String(py_path_str_of(p))),"),
 ("op-path-not-posix-normalised", A, "    crate::pyfmt::os::path_text(path)", "    path.to_string_lossy().into_owned()"),
 ("op-kind-value-lowercased", A, "    out.insert(\"kind\".to_owned(), kind.clone());", "    out.insert(\"kind\".to_owned(), Value::String(kind_text.to_lowercase()));"),
 ("op-basis-of-other-item", A, "        basis(git, repo_root, &state, work_item_id)?,", "        basis(git, repo_root, &state, &Value::String(\"wi\".to_owned()))?,"),
 ("op-basis-before-exists", A, "    out.insert(\n        \"exists\".to_owned(),", "    let early = basis(git, repo_root, &state, work_item_id)?;\n    let _ = early;\n    out.insert(\n        \"exists\".to_owned(),"),
 # shim
 ("shim-root-unnormalised", OPS, "        \"op_resolve_artifact\" => {\n            let root = root_at(a0, \"repo_root\")?;", "        \"op_resolve_artifact\" => {\n            let root = c.string(a0, \"repo_root\")?.to_owned();"),
 ("shim-kind-work-item-swapped", OPS, "                    c.value(a2, \"kind\")?,\n                    c.value(a1, \"work_item\")?,", "                    c.value(a1, \"work_item\")?,\n                    c.value(a2, \"kind\")?,"),
]

# The phase table of `_review_bundle`: one mutant per member that drops it from the plan stage and one
# per other phase that adds it, the spellings of a phase (padding, a prefix of a member, a member as
# the end of a text, a NUL), and the same for the kind check; `exists` on a lexically cleaned path,
# on a readable file only and not on a link that leaves the root; a `plan_path` of "0" taken as empty;
# a file name with three leading slashes joined with two.
PLAN_PHASES = ["AMENDING_PLAN", "AWAITING_EXTERNAL_PLAN_REVIEW", "AWAITING_LOCAL_PLAN_REVIEW",
               "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW", "AWAITING_PLAN_APPROVAL", "PLANNING", "REVISING_PLAN",
               "SELF_REVIEWING_PLAN"]
OTHER_PHASES = ["APPLYING_REVIEW_FEEDBACK", "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW", "AWAITING_FUNCTIONAL_REVIEW",
                "AWAITING_LOCAL_IMPLEMENTATION_REVIEW", "AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW",
                "AWAITING_TECHNICAL_APPROVAL", "AWAITING_USER_ACCEPTANCE", "FIXING_FUNCTIONAL_FINDINGS",
                "IMPLEMENTING", "LEGACY_READY", "MILESTONE_COMPLETE", "SELF_REVIEWING_IMPLEMENTATION"]
_PH = "PyKey::Str(s) => PLAN_STAGE_PHASES.contains(&s.as_str()),"
_KIND_BLOCK = ("    let known = match py_key(kind, Hashing::DictKey)? {\n"
               "        PyKey::Str(s) => ARTIFACT_KIND_NAMES.contains(&s.as_str()),\n")
_KIND_TEXT = "    let kind_text = kind.as_str().expect(\"a known kind is a str\");"
_EXISTS = ".is_some_and(|p| py_exists(&py_join(repo_root, p))),"
M += [("rb-phase-drop-" + p.lower().replace("_", "-"), A, _PH,
       "PyKey::Str(s) => s != \"%s\" && PLAN_STAGE_PHASES.contains(&s.as_str())," % p) for p in PLAN_PHASES]
M += [("rb-phase-add-" + p.lower().replace("_", "-"), A, _PH,
       "PyKey::Str(s) => s == \"%s\" || PLAN_STAGE_PHASES.contains(&s.as_str())," % p) for p in OTHER_PHASES]
M += [
 ("rb-phase-trim-start", A, _PH, "PyKey::Str(s) => PLAN_STAGE_PHASES.contains(&s.trim_start()),"),
 ("rb-phase-prefix-of-member", A, _PH, "PyKey::Str(s) => !s.is_empty() && PLAN_STAGE_PHASES.iter().any(|p| p.starts_with(s.as_str())),"),
 ("rb-phase-ends-with-member", A, _PH, "PyKey::Str(s) => PLAN_STAGE_PHASES.iter().any(|p| s.ends_with(p)),"),
 ("rb-phase-cut-at-nul", A, _PH, "PyKey::Str(s) => PLAN_STAGE_PHASES.contains(&s.split('\\0').next().unwrap_or(\"\")),"),
 ("op-kind-trim-start", A, _KIND_BLOCK + "        _ => false,\n    };\n    if !known {",
  "    let known = match py_key(kind, Hashing::DictKey)? {\n        PyKey::Str(s) => ARTIFACT_KIND_NAMES.contains(&s.trim_start()),\n        _ => false,\n    };\n    if !known {"),
 ("op-kind-cut-at-nul", A, _KIND_BLOCK + "        _ => false,\n    };\n    if !known {",
  "    let known = match py_key(kind, Hashing::DictKey)? {\n        PyKey::Str(s) => ARTIFACT_KIND_NAMES.contains(&s.split('\\0').next().unwrap_or(\"\")),\n        _ => false,\n    };\n    if !known {"),
 ("fb-name-triple-slash-as-double", A, "    Ok(py_join(&dir, Path::new(name)))",
  "    let name = if name.starts_with(\"///\") { format!(\"//{}\", name.trim_start_matches('/')) } else { name.to_owned() };\n    Ok(py_join(&dir, Path::new(&name)))"),
 ("pd-zero-text-is-empty", A, "Some(Value::String(s)) if !s.is_empty() => Some(", "Some(Value::String(s)) if !s.is_empty() && s != \"0\" => Some("),
 ("op-exists-lexical", A, _EXISTS,
  ".is_some_and(|p| {\n                    let mut clean = PathBuf::new();\n                    for part in py_join(repo_root, p).components() {\n                        match part {\n                            std::path::Component::ParentDir => {\n                                clean.pop();\n                            }\n                            std::path::Component::CurDir => {}\n                            other => clean.push(other.as_os_str()),\n                        }\n                    }\n                    py_exists(&clean)\n                }),"),
 ("op-exists-readable-only", A, _EXISTS, ".is_some_and(|p| std::fs::File::open(py_join(repo_root, p)).is_ok()),"),
 ("op-exists-inside-root-only", A, _EXISTS,
  ".is_some_and(|p| {\n                    let full = py_join(repo_root, p);\n                    if p.is_absolute() {\n                        return py_exists(&full);\n                    }\n                    match (std::fs::canonicalize(&full), std::fs::canonicalize(repo_root)) {\n                        (Ok(a), Ok(r)) => a.starts_with(&r),\n                        _ => false,\n                    }\n                }),"),
]
