#!/usr/bin/env python3
"""Lists the `psr1-*` cases of a pins file (`<case id> <defect id>` per line, as `gen_cases.py` writes it) in the
`cases = [...]` array of their defect-register entry in `rust/parity/defects/r1.toml` (an `[[extend]]` table the script adds
when the file has none for the id): an id already listed is left
alone, ids of `psr1-*` cases no longer in the file are dropped, and an entry no pin names is not touched.
Usage: register_pins.py PINS_FILE"""
import pathlib, re, sys, tomllib

REPO = pathlib.Path(__file__).resolve().parents[4]
toml = REPO / "rust/parity/defects/r1.toml"
pins = {}
for line in pathlib.Path(sys.argv[1]).read_text().splitlines():
    if line.strip():
        cid, defect = line.split()
        pins.setdefault(defect, []).append(cid)
text = toml.read_text()
for defect in sorted(set(pins) | {d["id"] for d in tomllib.loads(text).get("defect", []) + tomllib.loads(text).get("extend", []) if any(c.startswith("psr1-") for c in d["cases"])}):
    find = r'(\[\[(?:defect|extend)\]\]\nid = "%s"\n(?:(?!\[\[).)*?cases = \[)(.*?)(\]\n)' % re.escape(defect)
    block = re.search(find, text, re.S)
    if not block:
        text = text.rstrip("\n") + '\n\n[[extend]]\nid = "%s"\ncases = []\n' % defect
        block = re.search(find, text, re.S)
    kept = [i for i in re.findall(r'"([^"]+)"', block.group(2)) if not i.startswith("psr1-")]
    body = ", ".join('"%s"' % i for i in kept + sorted(pins.get(defect, [])))
    text = text[:block.start(2)] + body + text[block.end(2):]
tomllib.loads(text)
toml.write_text(text)
print({d: len(v) for d, v in sorted(pins.items())})
