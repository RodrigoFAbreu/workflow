#!/usr/bin/env python3
"""Write the slice register from the generated case-to-defect assignments."""
import json
from pathlib import Path
import sys

DESCRIPTIONS = {
    "DIV-G1-PYTHON-TRACEBACK": (
        "D-009. The frozen command reports the Python stack and source positions when an "
        "exception escapes. Rust reports the exception class and message without Python stack frames."
    ),
    "DIV-G1-NONUTF8-TEXT": (
        "D-006 and D-009. Python decodes undecodable text argument bytes with surrogateescape. "
        "Rust reports the UTF-8 conversion failure on string-valued operands that require "
        "decoded input. Filesystem path operands retain the original bytes."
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
