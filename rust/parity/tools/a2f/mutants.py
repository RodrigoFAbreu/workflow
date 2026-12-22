#!/usr/bin/env python3
"""Build hand-written A2f mutants in scratch and compare their pinning cases."""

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
    ("repeat-pr-consumption-result", "changed = !py_eq(&updated, state);", "changed = false;",
     "pr-mark-applied"),
    ("ignore-adoption-index", "    assert_index_clean_apart_from_state(cx.git, root)?;",
     "    let _ = assert_index_clean_apart_from_state(cx.git, root);", "policy-adopt-index-dirty"),
    ("skip-adoption-restore", "let state = txn.publish_for_commit(|state|",
     "let state = txn.publish(|state|", "policy-adopt-hook-refusal"),
    ("skip-retirement-recovery", "&& pending_field_set(",
     "&& false && pending_field_set(", "legacy-pending"),
    ("skip-retirement-validator", "        validate_legacy_retirement_commit(git, root, &commit, id)?;",
     "        let _ = validate_legacy_retirement_commit(git, root, &commit, id);",
     "legacy-post-commit-refusal"),
    ("skip-archive-creation", "let archive = if mode == MODES[0] {",
     "let archive = if mode == MODES[1] {", "archive-apply-ready"),
    ("ignore-prune-confirmation", "if let Some(text) = confirmation {",
     "if let Some(text) = confirmation.filter(|_| false) {", "archive-prune-prefix-refused"),
    ("ignore-second-prune-sentence", "matches.any(|listed| listed != names)",
     "matches.next().is_some_and(|listed| listed != names)", "archive-prune-multiple-sentences"),
    ("adoption-equality-always-true",
     "if rebuilt.is_ok_and(|candidate| py_eq(&candidate, state))\n                    && !py_eq(",
     "if rebuilt.is_ok()\n                    && !py_eq(", "policy-adopt-pending-other-lowered"),
    ("retirement-equality-always-true", "if rebuilt.is_ok_and(|candidate| py_eq(&candidate, state)) {",
     "if rebuilt.is_ok() {", "legacy-pending-other-revision"),
    ("adoption-clock-from-now", "&pending[\"adopted_at\"],\n                    &preview[\"lowered\"],",
     "&now,\n                    &preview[\"lowered\"],", "policy-adopt-pending-stored-clock"),
    ("retirement-clock-from-now",
     "retire_legacy_work_item(&before, &id_value, &item[\"last_transition\"], &text)",
     "retire_legacy_work_item(&before, &id_value, &json!(ctx.now), &text)",
     "legacy-pending-stored-clock"),
]


def main():
    scratch, report_path = [Path(arg).resolve() for arg in sys.argv[1:3]]
    selected = set(sys.argv[3:])
    assert selected <= {name for name, *_ in MUTANTS}, selected
    os.environ.update(TMPDIR=str(scratch), CARGO_BUILD_JOBS="4")
    results = {}
    original = RUST / "crates/workflow-core/src/step_a2f.rs"
    original_bytes = original.read_bytes()
    with tempfile.TemporaryDirectory(prefix="a2f-mutants-", dir=scratch) as dest:
        workspace = Path(dest) / "rust"
        shutil.copytree(RUST, workspace,
                        ignore=shutil.ignore_patterns("target", "cases", "__pycache__", ".git"))
        os.environ["PARITY_RUST_TARGET"] = str(workspace / "target/debug")
        source = workspace / original.relative_to(RUST)
        cargo = ["cargo", "build", "--locked", "--quiet", "-p", "workflow", "-p", "workflow-core",
                 "--bin", "workflow", "--bin", "workflow-core-a2f-forge"]

        def build():
            subprocess.run(cargo, cwd=workspace, check=True)

        build()
        for name, before, after, suffix in MUTANTS:
            if selected and name not in selected:
                continue
            case = parity.Case(PARITY / "cases" / f"a2f-{suffix}")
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
