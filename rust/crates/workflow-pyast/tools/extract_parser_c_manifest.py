#!/usr/bin/env python3
"""Extract the structural manifest of CPython's generated Parser/parser.c.

Usage: extract_parser_c_manifest.py <cpython-checkout>/Parser/parser.c > grammar/parser_c_rules.txt

The manifest is a derived, PSF-licensed file (see NOTICE). It records what the
port's parser generator must reproduce exactly, because the depth limit
(MAXSTACK) counts rule-function calls:

  K <len> <keyword> <type>   the reserved-keyword table, in table order
  S <soft keyword>           the soft-keyword list, in order
  T <rule> <number>          every `#define <rule>_type <number>`, in order
  R <rule>: <body>           every `// <rule>: <body>` comment above a rule
                             function, in file order (synthetic rules included);
                             a body continued on `//     | ...` lines is joined
                             with single spaces
  L <rule>                   the rules marked `// Left-recursive`

It is run once against the v3.14.10 checkout; nothing in CI runs it.
Python standard library only.
"""
import re
import sys


def main(path: str) -> int:
    text = open(path, encoding="utf-8").read()
    out = []
    kw = re.search(r"static KeywordToken \*reserved_keywords\[\] = \{(.*?)\n\};", text, re.S)
    if not kw:
        raise SystemExit("reserved_keywords not found")
    length = 0
    for block in re.findall(r"\(KeywordToken\[\]\) \{(.*?)\}\s*,?\n", kw.group(1) + "\n", re.S):
        for word, number in re.findall(r'\{"([^"]+)", (\d+)\}', block):
            out.append(f"K {length} {word} {number}")
        length += 1
    soft = re.search(r"static char \*soft_keywords\[\] = \{(.*?)\};", text, re.S)
    if not soft:
        raise SystemExit("soft_keywords not found")
    for word in re.findall(r'"([^"]+)"', soft.group(1)):
        out.append(f"S {word}")
    for rule, number in re.findall(r"^#define (\w+)_type (\d+)$", text, re.M):
        out.append(f"T {rule} {number}")
    lines = text.split("\n")
    for i, line in enumerate(lines):
        if line == "// Left-recursive":
            m = re.match(r"// (\w+):", lines[i + 1])
            if not m:
                raise SystemExit(f"unexpected line after Left-recursive: {lines[i + 1]!r}")
            out.append(f"L {m.group(1)}")
        m = re.match(r"// (\w+):( .*)?$", line)
        if m:
            body = (m.group(2) or "").strip()
            j = i + 1
            while lines[j].startswith("//     "):
                body = (body + " " + lines[j][2:].strip()).strip()
                j += 1
            out.append(f"R {m.group(1)}: {body}")
    sys.stdout.write("\n".join(out) + "\n")
    return 0


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    sys.exit(main(sys.argv[1]))
