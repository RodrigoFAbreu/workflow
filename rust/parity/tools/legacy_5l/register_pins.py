#!/usr/bin/env python3
"""Lists the `ps5l-*` cases of a pins file (`<case id> <defect id>` per line, as `gen_cases.py`
writes it) in the `cases = [...]` array of their defect-register entry in `rust/parity/defects.toml`;
an id already listed is left alone, and ids of `ps5l-*` cases no longer in the file are dropped.
Usage: register_pins.py PINS_FILE"""
import pathlib, re, sys

REPO = pathlib.Path(__file__).resolve().parents[4]
toml = REPO / "rust/parity/defects.toml"
pins = {}
for line in pathlib.Path(sys.argv[1]).read_text().splitlines():
    if line.strip():
        cid, defect = line.split()
        pins.setdefault(defect, []).append(cid)
text = toml.read_text()
for defect in set(pins) | set(re.findall(r'"(ps5l-[^"]+)"', text) and re.findall(r'^id = "(DIV-[^"]+)"', text, re.M)):
    block = re.search(r'(\[\[defect\]\]\nid = "%s"\n.*?\ncases = \[)(.*?)(\]\n)' % re.escape(defect), text, re.S)
    if not block:
        sys.exit("no register entry " + defect)
    ids = re.findall(r'"([^"]+)"', block.group(2))
    kept = [i for i in ids if not i.startswith("ps5l-")]
    new = kept + sorted(pins.get(defect, []))
    body = ", ".join('"%s"' % i for i in new)
    text = text[:block.start(2)] + body + text[block.end(2):]
toml.write_text(text)
print({d: len(v) for d, v in sorted(pins.items())})
