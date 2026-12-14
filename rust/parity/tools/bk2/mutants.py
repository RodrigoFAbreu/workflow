#!/usr/bin/env python3
"""Build one Rust mutant at a time in SCRATCH. Usage: mutants.py SCRATCH OUT.json [NAME ...]."""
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

D = "pure_state/backlog_decl.rs"
IO = "backlog_io.rs"
C = "backlog_commands.rs"
CLI = "backlog_cli.rs"

# The five declaration mutations reapply BK1/5j's handoff checks to the
# diagnostic loader, where type/path order is observable.
MUTANTS = [
    ("decl-file-problem-dropped", D, 'path_problem(repo_root, Some(value))', 'None::<String>.or_else(|| if name == "file" { None } else { path_problem(repo_root, Some(value)) })', "ps5j-classify-declared-backlog-backlog-abs-file"),
    ("decl-roadmap-problem-dropped", D, 'path_problem(repo_root, Some(value))', 'if name == "roadmap" { None } else { path_problem(repo_root, Some(value)) }', "ps5j-classify-declared-backlog-backlog-abs-roadmap"),
    ("decl-same-path-allowed", D, "if file == roadmap {", "if false {", "ps5j-classify-declared-backlog-backlog-same"),
    ("decl-same-path-case-insensitive", D, "if file == roadmap {", "if file.eq_ignore_ascii_case(&roadmap) {", "ps5j-classify-declared-backlog-backlog-file-vs-roadmap-differ-case"),
    ("decl-roadmap-type-before-file-path", D, 'let file = path("file", file)?;', 'if !roadmap.is_string() { return Err(declaration_error("`backlog.roadmap` must be a string path")); }\n    let file = path("file", file)?;', "bk2-cli-declaration-file-before-roadmap"),
    ("path-unlisted-allowed", D, 'return Some(format!("`{part}` differs in case from the name on disk"));', "return None;", "bk1-path-unlisted-thread"),
    ("path-lstat-error-allowed", D, "Err(e) => return Some(inspect_problem(e)),\n        }\n        let entries", "Err(_) => return None,\n        }\n        let entries", "bk2-cli-declaration-not-directory"),
    ("conflict-next-step", D, "move the path out of the protected area in the `backlog` key ", "move the path out of the protected area ", "bk2-cli-conflict-recovery"),
    ("conflict-skip-representative", D, 'declaration.roadmap.clone(),\n        REPRESENTATIVE_ITEM_PAGE.to_owned(),', 'declaration.roadmap.clone(),\n        "elsewhere".to_owned(),', "bk2-cli-conflict-protected"),
    ("atomic-leave-temp", IO, 'let _ = fs::remove_file(&tmp);', '', "bk2-file-write-rename-injected"),
    ("publish-drop-mode", IO, 'Some(meta) if meta.is_file() => Ok(mode(&meta)),', 'Some(meta) if meta.is_file() => Ok(0o644),', "bk2-cli-accept-existing-modes"),
    ("restore-drop-mode", IO, "mode(&meta) != saved.mode", "mode(&meta) != mode(&meta)", "bk2-file-restore-same-bytes-mode"),
    ("accept-skip-restore", C, "if let Err(error) = publish() {\n            restore(seams.temp, &file_path, Some(&file))?;", "if let Err(error) = publish() {\n            let _ = file;", "bk2-cli-accept-gen-change"),
    ("replace-manual-by-default", IO, "page.filter(|_| !replace)", "page.filter(|_| !replace && false)", "bk2-cli-generate-manual"),
    ("wrong-generator-environment", IO, '"WORKFLOW_BACKLOG_SHA256".into()', '"WORKFLOW_BACKLOG_DIGEST".into()', "bk2-cli-generate-gen-ok"),
    ("ignore-generator-mutation", IO, "if !unchanged {", "if !unchanged && false {", "bk2-cli-generate-gen-change"),
    ("accept-crlf-marker", IO, 'let body = line.strip_prefix(MARKER)?', 'let line = line.strip_suffix(b"\\r").unwrap_or(line);\n    let body = line.strip_prefix(MARKER)?', "bk2-cli-generate-gen-crlf"),
    ("stamp-always-lf", IO, 'if line.ends_with(b"\\n") { "\\n" } else { "" }', '"\\n"', "bk2-cli-generate-gen-eof"),
    ("check-ignore-page-digest", IO, 'if page_digest.expect("page digest") != sha(&[before, after].concat()) {', 'if page_digest.expect("page digest") != sha(&[before, after].concat()) && false {', "bk2-cli-check-gen-wrong-page"),
    ("no-recovery", C, 'if !next.contains("continue the acceptance at step 4") {', 'if next.contains("continue the acceptance at step 4") {', "bk2-cli-accept-idea"),
    ("stale-status-two", CLI,  'if code(&error) == "roadmap_stale" {\n                1\n            } else {\n                2\n            }', '2', "bk2-cli-check-page-absent"),
]


def main():
    scratch, target = map(lambda value: Path(value).resolve(), sys.argv[1:3])
    selected = set(sys.argv[3:])
    assert selected <= {mutant[0] for mutant in MUTANTS}, selected
    os.environ.update(TMPDIR=str(scratch), CARGO_BUILD_JOBS="4", PYTHONDONTWRITEBYTECODE="1")
    report = {}
    with tempfile.TemporaryDirectory(prefix="bk2-mutants-", dir=scratch) as dest:
        workspace = Path(dest) / "rust"
        shutil.copytree(RUST, workspace, symlinks=True,
                        ignore=shutil.ignore_patterns("target", "cases", "__pycache__", ".git"))
        os.environ["PARITY_RUST_TARGET"] = str(workspace / "target/debug")
        cargo = ["cargo", "build", "--locked", "-q", "-p", "workflow", "-p", "workflow-core",
                 "--bin", "workflow", "--bin", "workflow-core-parity-shim"]

        def check(name):
            case = parity.Case(PARITY / "cases" / name)
            status, detail, *_ = parity.run_case("check", case)
            return status, detail

        subprocess.run(cargo, cwd=workspace, check=True)
        if not selected:
            path = workspace / "crates/workflow-core/src" / C
            source = path.read_text()
            old = "restore(seams.temp, &file_path, Some(&file))?;\n            restore(seams.temp, &page_path, page.as_ref())?;"
            new = "restore(seams.temp, &page_path, page.as_ref())?;\n            restore(seams.temp, &file_path, Some(&file))?;"
            assert source.count(old) == 2
            for index, name in enumerate(("accept", "generate")):
                before, after = source.split(old, 1)
                mutated = before + new + after if index == 0 else before + old + after.replace(old, new, 1)
                path.write_text(mutated)
                try:
                    test = subprocess.run(["cargo", "test", "--locked", "-q", "-p", "workflow-core", "--lib", "commands_restore_backlog_before_page_when_both_fail"], cwd=workspace, capture_output=True, text=True)
                    result = {"status": "killed" if test.returncode and "assertion `left == right` failed" in (test.stdout + test.stderr) else "survived", "case": name}
                finally:
                    path.write_text(source)
                report["restore-order-" + name] = result
                print("restore-order-" + name, result["status"], flush=True)
                target.write_text(json.dumps(report, indent=2) + "\n")
        for label, src, old, new, case in MUTANTS:
            if selected and label not in selected:
                continue
            status, detail = check(case)
            if status != "PASS":
                raise RuntimeError(f"baseline failed for {case}: {status} {detail}")
            path = workspace / "crates/workflow-core/src" / src
            source = path.read_text()
            if source.count(old) != 1:
                result = {"status": "invalid mutation", "matches": source.count(old)}
            else:
                path.write_text(source.replace(old, new))
                try:
                    build = subprocess.run(cargo, cwd=workspace, capture_output=True, text=True)
                    if build.returncode:
                        result = {"status": "build failed", "detail": build.stderr[-1200:]}
                    else:
                        status, detail = check(case)
                        result = {"status": {"FAIL": "killed", "PASS": "survived"}.get(status, status),
                                  "case": case, "detail": detail}
                finally:
                    path.write_text(source)
                    subprocess.run(cargo, cwd=workspace, check=True)
            report[label] = result
            print(label, result["status"], case, flush=True)
            target.write_text(json.dumps(report, indent=2) + "\n")
    print(f"{sum(result['status'] == 'killed' for result in report.values())}/{len(report)} killed")
    return any(result["status"] != "killed" for result in report.values())


if __name__ == "__main__":
    sys.exit(main())
