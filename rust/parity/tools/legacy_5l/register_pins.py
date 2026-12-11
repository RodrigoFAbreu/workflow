#!/usr/bin/env python3
"""Lists the `ps5l-*` cases of a pins file (`<case id> <defect id>` per line, as `gen_cases.py`
writes it) in the `cases = [...]` array of their defect-register entry in `rust/parity/defects/s5l.toml` (an `[[extend]]` table the script adds
when the file has none for the id);
ids of `ps5l-*` cases no longer in the file are dropped, and the list is rewritten in sorted order. With KEPT_FILE
(the ids `trim.py` wrote, one per line) only the pins that are kept cases are listed: the trim keeps one pin per
distinct Rust answer, so a pin it merged is not a case of the corpus.
Usage: register_pins.py PINS_FILE [KEPT_FILE]"""
import pathlib, re, sys

REPO = pathlib.Path(__file__).resolve().parents[4]
toml = REPO / "rust/parity/defects/s5l.toml"
kept = set(pathlib.Path(sys.argv[2]).read_text().split()) if len(sys.argv) > 2 else None
pins = {}
for line in pathlib.Path(sys.argv[1]).read_text().splitlines():
    if line.strip():
        cid, defect = line.split()
        if kept is not None and cid not in kept:
            continue
        pins.setdefault(defect, []).append(cid)
text = toml.read_text()
for defect in set(pins) | set(re.findall(r'"(ps5l-[^"]+)"', text) and re.findall(r'^id = "(DIV-[^"]+)"', text, re.M)):
    find = r'(\[\[(?:defect|extend)\]\]\nid = "%s"\n(?:(?!\[\[).)*?cases = \[)(.*?)(\]\n)' % re.escape(defect)
    block = re.search(find, text, re.S)
    if not block:
        text = text.rstrip("\n") + '\n\n[[extend]]\nid = "%s"\ncases = []\n' % defect
        block = re.search(find, text, re.S)
    ids = re.findall(r'"([^"]+)"', block.group(2))
    kept = [i for i in ids if not i.startswith("ps5l-")]
    new = kept + sorted(pins.get(defect, []))
    body = ", ".join('"%s"' % i for i in new)
    text = text[:block.start(2)] + body + text[block.end(2):]
toml.write_text(text)
print({d: len(v) for d, v in sorted(pins.items())})
