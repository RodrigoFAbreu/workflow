#!/usr/bin/env python3
"""Lists the `ps5n-*` cases of a pins file (`<case id> <defect id>` per line, as `gen_cases.py`
writes it) in the `cases = [...]` array of their defect-register entry in `rust/parity/defects/s5n.toml` (an `[[extend]]` table the script adds
when the file has none for the id);
an id already listed is left alone, and ids of `ps5n-*` cases no longer in the file are dropped.
Usage: register_pins.py PINS_FILE"""
import pathlib, re, sys

REPO = pathlib.Path(__file__).resolve().parents[4]
toml = REPO / "rust/parity/defects/s5n.toml"
pins = {}
for line in pathlib.Path(sys.argv[1]).read_text().splitlines():
    if line.strip():
        cid, defect = line.split()
        pins.setdefault(defect, []).append(cid)
text = toml.read_text()
for defect in set(pins) | set(re.findall(r'"(ps5n-[^"]+)"', text) and re.findall(r'^id = "(DIV-[^"]+)"', text, re.M)):
    find = r'(\[\[(?:defect|extend)\]\]\nid = "%s"\n(?:(?!\[\[).)*?cases = \[)(.*?)(\]\n)' % re.escape(defect)
    block = re.search(find, text, re.S)
    if not block:
        text = text.rstrip("\n") + '\n\n[[extend]]\nid = "%s"\ncases = []\n' % defect
        block = re.search(find, text, re.S)
    ids = re.findall(r'"([^"]+)"', block.group(2))
    kept = [i for i in ids if not i.startswith("ps5n-")]
    new = kept + sorted(pins.get(defect, []))
    body = ", ".join('"%s"' % i for i in new)
    text = text[:block.start(2)] + body + text[block.end(2):]
toml.write_text(text)
print({d: len(v) for d, v in sorted(pins.items())})
