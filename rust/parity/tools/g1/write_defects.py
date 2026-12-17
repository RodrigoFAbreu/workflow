#!/usr/bin/env python3
"""Write the slice register from the generated case-to-defect assignments."""
import json
from pathlib import Path
import sys

DESCRIPTIONS = {
    "DIV-G1-REALPATH-LOCALE": (
        "D-006. Under a strict UTF-8 stdout locale Python raises UnicodeEncodeError on a non-UTF-8 "
        "realpath or preflight ID; Rust writes raw bytes. Under C.UTF-8 both write bytes."
    ),
    "DIV-G1-NONUTF8-TEXT": (
        "D-006 and D-009. Python decodes undecodable text argument bytes with surrogateescape. "
        "Rust rejects non-UTF-8 item IDs in seven helpers and guard head, previous head, "
        "revision and base operands before reading state. Filesystem path operands retain bytes."
    ),
}

data = json.load(sys.stdin)
target = Path(__file__).resolve().parents[2] / "defects/g1.toml"
with target.open("w") as out:
    for key, cases in sorted(data.items()):
        out.write("[[defect]]\n" if key in DESCRIPTIONS else "[[extend]]\n")
        out.write(f"id = {json.dumps(key)}\n")
        if key in DESCRIPTIONS:
            out.write(f'kind = "divergence"\ndescription = {json.dumps(DESCRIPTIONS[key])}\n')
            out.write('link = "rust/crates/workflow-core/docs/protocol/g1.md"\n')
        out.write("cases = [\n" + "".join(f"  {json.dumps(case)},\n" for case in cases) + "]\n\n")
