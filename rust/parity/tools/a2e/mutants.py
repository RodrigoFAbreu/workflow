#!/usr/bin/env python3
"""Build hand-written A2e mutants in scratch and compare their pinning cases."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

PARITY = Path(__file__).resolve().parents[2]
RUST = PARITY.parent
sys.path.insert(0, str(PARITY))
sys.dont_write_bytecode = True
import parity

MUTANTS = [
    ("skip-adoption", 'let adopted = ctx.work_item()["phase"] == "LEGACY_READY";',
     'let adopted = false;', "legacy-ok"),
    ("ignore-live-checklist", "if live != recorded {", "if false && live != recorded {",
     "evidence-mismatch"),
    ("ignore-existing-checklist", "evidence.filter(|(_, b)| *b == live)",
     "evidence.filter(|(_, b)| *b != live)", "checklist-reused"),
    ("skip-consumed-check", "    assert_functional_review_not_already_consumed(\n"
     "        ctx.seams.git,\n        &ctx.repo_root,\n        &ctx.work_item_id,\n    )?;\n",
     "", "begin-consumed"),
    ("omit-child-derived-registry", 'format!("docs/ai-workflow/registry/{id}-registry.json")',
     'format!("docs/ai-workflow/{id}-registry.json")', "child-create"),
    ("drop-applied-key", 'if let Some(key) = ctx.opts.get("--applied-pr-key") {',
     'if let Some(key) = ctx.opts.get("--unused-pr-key") {', "child-applied-key"),
    ("publish-stale-without-restore", "txn.publish_for_commit(|state|",
     "txn.publish(|state|", "stale-restore"),
    ("skip-backlog-preflight", "    backlog_preflight(ctx)?;",
     "    let _ = backlog_preflight(ctx);", "satisfy-backlog-refuses"),
    ("drop-acceptance-confirmation", "fn accept_complete(ctx: &mut Ctx<'_>) -> S<Done> {\n    confirmation(ctx)?;",
     "fn accept_complete(ctx: &mut Ctx<'_>) -> S<Done> {\n    let _ = confirmation(ctx);",
     "complete-bad-confirmation"),
    ("omit-policy-trailer", 'trailers.push(format!("Workflow-Gate-Satisfied-By: {trailer}"));',
     'let _ = trailer;', "finish-policy"),
    ("forget-staged-completion", "if staged.as_ref().is_ok_and(|text| {",
     "if false && staged.as_ref().is_ok_and(|text| {", "finish-reentry"),
    ("commit-whole-finish-index", "&git,\n            ctx.seams.temp,",
     "ctx.seams.git,\n            ctx.seams.temp,", "finish-foreign-index"),
    ("ignore-malformed-committed-state", 'let items = py_get(&head, "work_items")?.unwrap_or(&empty);',
     'let items = head.get("work_items").unwrap_or(&empty);', "finish-head-nonobject"),
    ("ignore-malformed-approval", 'py_get(approval, "status")?.cloned().unwrap_or(Value::Null)',
     'approval["status"].clone()', "evidence-malformed-approval"),
    ("overwrite-conflicting-staged-state", 'if !git(\n        ctx,\n        &["git", "diff", "--name-only", "--cached", "HEAD", "--", path],',
     'if false && !git(\n        ctx,\n        &["git", "diff", "--name-only", "--cached", "HEAD", "--", path],',
     "finish-cleared-active-dirty-index"),
]


def main():
    scratch, report_path = [Path(arg).resolve() for arg in sys.argv[1:3]]
    selected = set(sys.argv[3:])
    assert selected <= {name for name, *_ in MUTANTS}, selected
    os.environ.update(TMPDIR=str(scratch), CARGO_BUILD_JOBS="4")
    results = {}
    original = RUST / "crates/workflow-core/src/step_a2e.rs"
    original_bytes = original.read_bytes()
    with tempfile.TemporaryDirectory(prefix="a2e-mutants-", dir=scratch) as dest:
        workspace = Path(dest) / "rust"
        shutil.copytree(RUST, workspace,
                        ignore=shutil.ignore_patterns("target", "cases", "__pycache__", ".git"))
        os.environ["PARITY_RUST_TARGET"] = str(workspace / "target/debug")
        source = workspace / original.relative_to(RUST)
        cargo = ["cargo", "build", "--locked", "--quiet", "-p", "workflow", "--bin", "workflow"]

        def build():
            subprocess.run(cargo, cwd=workspace, check=True)

        build()
        for name, before, after, suffix in MUTANTS:
            if selected and name not in selected:
                continue
            case = parity.Case(PARITY / "cases" / f"a2e-{suffix}")
            baseline, detail, *_ = parity.run_case("check", case)
            if baseline not in {"PASS", "DIVERGED"}:
                raise RuntimeError(f"{case.id}: baseline {baseline}: {detail}")
            text = original_bytes.decode()
            assert text.count(before) == 1, (name, text.count(before))
            try:
                source.write_text(text.replace(before, after))
                build()
                status, detail, *_ = parity.run_case("check", case)
            finally:
                source.write_bytes(original_bytes)
            assert source.read_bytes() == original_bytes
            results[name] = {"case": case.id, "status": "killed" if status == "FAIL" else status,
                             "detail": detail}
            print(f"{name}: {results[name]['status']}", flush=True)
            report_path.write_text(json.dumps(results, indent=2) + "\n")
            build()
    assert original.read_bytes() == original_bytes
    return any(result["status"] != "killed" for result in results.values())


if __name__ == "__main__":
    sys.exit(main())
