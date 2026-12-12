#!/usr/bin/env python3
"""Hand-written mutants of slice FG1's Rust port, each a one-place change of a behaviour the
`fg1-*` cases are meant to pin. For each: apply, rebuild the shim, run `parity.py check` over the
cases listed in CASES_FILE, record how many fail, restore. A mutant no case kills is reported.
Run from the repository root; it edits `rust/crates/workflow-core/src` and restores it.
Usage: mutants.py CASES_FILE OUT.json [LABEL ...]"""
import json
import pathlib
import subprocess
import sys

SRC = pathlib.Path("rust/crates/workflow-core/src")
F, O, P = "fingerprint_finalize.rs", "fingerprint_fg1_ops.rs", "fingerprint_from_pin.rs"
MUTANTS = [
    ("binding-skipped", F, "    if !allow_rebind {\n        assert_manifest_binding_agrees(&manifest_path, &s(work_item_id), &s(&base_full))?;\n    }\n    let (digest, _) = match pin_dir {",
     "    let (digest, _) = match pin_dir {"),
    ("pin-ignored", F, "py_is_dir(&pin_dir).then_some(pin_dir.as_path()),", "None,"),
    ("revision-line-always", F, "    if !plan_revision.is_null() {\n        lines.push(format!(\"plan_revision", "    if true {\n        lines.push(format!(\"plan_revision"),
    ("none-marker-dropped", F, "        lines.push(\"(none)\".into());\n    } else {", "    } else {"),
    ("recompute-dropped", F, "    if recomputed != digest {\n        return Err(wf(\n            \"ReviewContentIdNotIdempotentError\",\n            pair_repr(&digest, &recomputed),\n        ));\n    }\n    replace_manifest(bundle_dir, &final_content, pid)?;\n    Ok((digest, bundle_id))\n}\n\n/// `write_manifest_with_verified_identifiers_for_work_item",
     "    let _ = recomputed;\n    replace_manifest(bundle_dir, &final_content, pid)?;\n    Ok((digest, bundle_id))\n}\n\n/// `write_manifest_with_verified_identifiers_for_work_item"),
    ("tmp-name", F, "\".{MANIFEST_FILENAME}.tmp-{pid}\"", "\"{MANIFEST_FILENAME}.tmp-{pid}\""),
    ("missing-first-only", F, "    if missing.is_empty() {\n        return Ok(());\n    }\n    Err(wf(\"MissingRequiredBundleFileError\", py_repr_list(&missing)))",
     "    if missing.is_empty() {\n        return Ok(());\n    }\n    Err(wf(\"MissingRequiredBundleFileError\", py_repr_list(&missing[..1])))"),
    ("staged-binding-skipped", F, "    if bundle_dir.is_some() && !allow_rebind {", "    if false {"),
    ("impl-type-before-binding", F, "    if !allow_rebind {\n        assert_manifest_binding_agrees(&manifest_path, &s(work_item_id), &s(&base_full))?;\n    }\n    // the id computation's own first two steps",
     "    validate_work_item_type(work_item_type)?;\n    if !allow_rebind {\n        assert_manifest_binding_agrees(&manifest_path, &s(work_item_id), &s(&base_full))?;\n    }\n    // the id computation's own first two steps"),
    ("impl-null-entry-attribute", F, "        None | Some(Value::Null) => return Err(wf(\"UnknownWorkItemError\", work_item_id)),", "        None => return Err(wf(\"UnknownWorkItemError\", work_item_id)),"),
    ("impl-revision-shown-null", F, "let shown = |v: &Value| (!v.is_null()).then(|| py_str_value(v));", "let shown = |v: &Value| Some(py_str_value(v));"),
    ("close-pin-skipped", F, "            if py_is_dir(&pin_dir) {", "            if false {"),
    ("close-test-results-uncaught", F, "                    \"TestResultsStaleError\",", "                    \"TestResultsStale\","),
    ("close-active-ignored", F, "                None => active,\n", "                None => Value::Null,\n"),
    ("close-entry-truthy", F, "                Some(entry) if py_truthy(entry) => {", "                Some(entry) => {"),
    ("close-tmp-kept", F, "    rmtree_ignore_errors(&tmp);\n    Ok((Some(recorded_bundle_id), result?))", "    Ok((Some(recorded_bundle_id), result?))"),
    ("close-mismatch-two-way", F, "    if !(recorded_bundle_id == ondisk_bundle_id && ondisk_bundle_id == extracted_bundle_id) {",
     "    if recorded_bundle_id != ondisk_bundle_id {"),
    ("fin-withdraw-skipped", F, "        if let Some(work_item_id) = work_item_id {\n            let quarantine", "        if let Some(work_item_id) = work_item_id.filter(|_| false) {\n            let quarantine"),
    ("fin-clear-skipped", F, "    if let Some(work_item_id) = work_item_id {\n        clear_rejected_marker_if_present(repo_root, work_item_id)?;\n    }\n    Ok(vec![\n",
     "    Ok(vec![\n"),
    ("staged-refusal-caught", F, "        Err(e) if e.is_parity_domain_refusal() => return Err(e),\n", ""),
    ("staged-message-class", F, "        Err(e) => (None, Some(format!(\"{}: {}\", e.class_name(), e.message()))),", "        Err(e) => (None, Some(e.message())),"),
    ("staged-marker-kept", F, "            promote_plan_stage_staging(repo_root, work_item_id, token)?;\n            clear_rejected_marker_if_present(repo_root, work_item_id)?;",
     "            promote_plan_stage_staging(repo_root, work_item_id, token)?;"),
    ("consumed-binding-any", F, "        Some(b @ Value::Object(_)) => py_get(b, \"consumed\")?,", "        Some(b) => py_get(b, \"consumed\")?,"),
    ("consumed-falsy-entry", F, "        Some(v) if py_truthy(v) => v,\n        _ => &empty,", "        Some(v) => v,\n        _ => &empty,"),
    ("pin-filemode-ignored", P, "    let executable = core_file_mode_enabled(git, repo_root)? && {", "    let executable = {"),
    ("pin-absent-as-entry", P, "            return Err(wf(\"AbsentProtectedPathError\", text.clone()));", "            let _ = text;"),
    ("ops-root-not-fixed", O, "            out.stdout = format!(\"{PARITY_WORKTREE_ROOT}\\n\").into_bytes();", "            out.stdout = format!(\"{PARITY_WORKTREE_ROOT}/\\n\").into_bytes();"),
    ("race-not-run", O, "            if let Err(BadRequest(m)) = run_steps(self.op, self.steps, self.root) {", "            if let Err(BadRequest(m)) = run_steps(self.op, &[], self.root) {"),
]


def run(cmd):
    return subprocess.run(cmd, capture_output=True, text=True)


def main():
    cases_file, out = sys.argv[1], sys.argv[2]
    only = set(sys.argv[3:])
    results = {}
    for label, name, old, new in MUTANTS:
        if only and label not in only:
            continue
        path = SRC / name
        text = path.read_text()
        if text.count(old) != 1:
            results[label] = "pattern not found once (%d)" % text.count(old)
            print(label, results[label], flush=True)
            continue
        path.write_text(text.replace(old, new))
        try:
            b = run(["cargo", "build", "-q", "-p", "workflow-core", "--bin", "workflow-core-parity-shim",
                     "--manifest-path", "rust/Cargo.toml"])
            if b.returncode != 0:
                results[label] = "build failed: " + b.stderr[-300:]
            else:
                c = run([sys.executable, "rust/parity/parity.py", "check", "rust/parity/cases",
                         "--cases-from", cases_file, "--jobs", "8"])
                fails = [ln.split()[1].rstrip(":") for ln in c.stdout.splitlines() if ln.startswith("FAIL")]
                results[label] = {"killed_by": len(fails), "first": fails[:3]}
        finally:
            path.write_text(text)
        print(label, results[label], flush=True)
    run(["cargo", "build", "-q", "-p", "workflow-core", "--bin", "workflow-core-parity-shim",
         "--manifest-path", "rust/Cargo.toml"])
    pathlib.Path(out).write_text(json.dumps(results, indent=1))
    alive = [k for k, v in results.items() if not (isinstance(v, dict) and v["killed_by"])]
    print("mutants:", len(MUTANTS), "alive or broken:", alive)


main()
