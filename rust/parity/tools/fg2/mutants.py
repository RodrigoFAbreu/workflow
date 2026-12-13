"""Slice FG2's mutant sample: each mutant edits the port, rebuilds and runs `parity.py check` over the
`fg2-*` cases (a list file); the port is restored after each. Usage: mutants.py WORKTREE LIST LOG [NAME]"""
import subprocess, sys, pathlib
WT = pathlib.Path(sys.argv[1]); LIST = sys.argv[2]; LOG = pathlib.Path(sys.argv[3])
F = WT / "rust/crates/workflow-core/src/fingerprint_changes.rs"
G = WT / "rust/crates/workflow-core/src/fingerprint_git.rs"
M = [
 ("shortcut-no-old-check", F, "if previous_id.as_str() == Some(current_id.as_str()) && old_is_this_plan {", "if previous_id.as_str() == Some(current_id.as_str()) {"),
 ("section-error-reason", F, "ChangesSection::Unavailable(SECTION_UNIDENTIFIABLE.to_owned())\n            }", "ChangesSection::Unavailable(SECTION_NO_RECORD.to_owned())\n            }"),
 ("diff-new-sets-only", F, "for sets in [old_sets, new_sets] {", "for sets in [new_sets] {"),
 ("snapshot-ignores-filemode", F, "let executable = core_file_mode_enabled(git, repo_root)? && {", "let executable = {"),
 ("header-item-unchecked", F, "if named.is_some_and(|w| w != work_item_id)\n        ||", "if"),
 ("prefix-nonstr-skipped", G, "                Value::String(_) => {}\n", "                Value::String(_) => {}\n                _ if true => {}\n"),
 ("pin-diff-prefixes", F, '                ("", ""),\n            )?);', '                ("a/", "b/"),\n            )?);'),
 ("preamble-accepts-cr", F, 'let hex = std::str::from_utf8(hex).ok()?;', 'let hex = std::str::from_utf8(hex).ok()?.trim_end_matches(\'\\r\');'),
 ("revision-lt-3", F, 'if digits.len() > 1 || digits.as_str() >= "2"', 'if digits.len() > 1 || digits.as_str() >= "3"'),
 ("findings-no-rstrip", F, "findings: baseline.verdict_text.trim_end_matches('\\n').to_owned(),\n            diff: plan_pin_diff", "findings: baseline.verdict_text.clone(),\n            diff: plan_pin_diff"),
]
out = []
for name, path, old, new in M:
    if len(sys.argv) > 4 and name != sys.argv[4]:
        continue
    src = path.read_text()
    if old not in src:
        out.append(f"{name}: PATTERN MISSING"); continue
    path.write_text(src.replace(old, new, 1))
    try:
        b = subprocess.run(["cargo", "build", "-q", "-p", "workflow-core"], cwd=WT / "rust", capture_output=True, text=True)
        if b.returncode != 0:
            out.append(f"{name}: BUILD FAILED {b.stderr[-300:]}"); continue
        r = subprocess.run([sys.executable, "rust/parity/parity.py", "check", "rust/parity/cases", "--cases-from", LIST, "--jobs", "8"], cwd=WT, capture_output=True, text=True)
        fails = [l.split()[1].rstrip(":") for l in r.stdout.splitlines() if l.startswith("FAIL")]
        out.append(f"{name}: killed by {len(fails)} e.g. {fails[:3]}")
    finally:
        path.write_text(src)
    print(out[-1], flush=True)
subprocess.run(["cargo", "build", "-q", "-p", "workflow-core"], cwd=WT / "rust")
LOG.write_text("\n".join(out) + "\n")
