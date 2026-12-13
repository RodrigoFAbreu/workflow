#!/usr/bin/env python3
"""Write deterministic BK1 function inputs. Record their outputs with parity.py record."""
import base64
import json
from pathlib import Path
import sys

PARITY = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(PARITY))
from parity import store_tree

CASES = {}


def add(op, name, *args, files=None, chmod=None, **kwargs):
    cid = f"bk1-{op.replace('_', '-')}-{name}"
    assert cid not in CASES, cid
    case = {
        "id": cid, "kind": "function", "description": name.replace("-", " "),
        "function": {
            "python": f"parity_wrappers.bk1_{op}",
            "rust_op": f"bk1.{op}",
            "rust_shim": ["{RUST_TARGET}/workflow-core-parity-shim"],
        },
        "args": args,
        "kwargs": kwargs,
        "cwd_tree": files is not None,
        "env": {},
        "normalize": [],
    }
    if chmod:
        case["chmod"] = chmod
    CASES[cid] = case, files


def b64(raw):
    return {"b64": base64.b64encode(raw).decode()}


HEAD = "version: 1\nitems:\n"
ITEM = "  - id: alpha\n    title: Alpha\n    order: 1\n    status: next"
BASE = HEAD + ITEM


def parse(name, text, **kwargs):
    add("parse", name, text, **kwargs)


for name, text in {
    "empty": "",
    "blank-lines": "\n\n   # comment\n\n",
    "missing-items": "version: 1\n",
    "missing-version": "items: [] # none\n",
    "empty-items-eof": HEAD,
    "empty-items-closed": "items: # comment\nversion: 1",
    "empty-items": "items: []\nversion: 1\n",
    "item-list": "version: 1\nitems: [alpha]",
    "item-list-scalar": "version: 1\nitems: alpha",
    "version-empty": "version: # comment\nitems: []",
    "version-repeated": "version: 1\nversion: 2\n",
    "items-repeated": HEAD + "items: []",
    "unknown-top": "other: 1",
    "document-start": "---\n" + BASE,
    "document-end": BASE + "\n...",
    "directive": "%YAML 1.2\n" + BASE,
    "invalid-key": "version 1\n",
    "invalid-key-first": "1version: 1",
    "invalid-key-rest": "vers.ion: 1",
    "no-colon-space": "version:1",
    "double-colon-space": "version:  1",
    "two-spaces": HEAD + "  id: alpha",
    "outside-item": "version: 1\nitems: []\n  - id: alpha",
    "extra-item-dash-space": HEAD + "  -  id: alpha",
    "extra-list-dash-space": BASE + "\n    depends_on:\n      -  beta",
    "four-space-dash": BASE + "\n    - beta",
    "four-without-item": HEAD + "    id: alpha",
    "six-space-dash": BASE + "\n      - beta",
    "other-indentation": BASE + "\n     title: Other",
    "unknown-field": BASE + "\n    odd: Odd",
    "duplicate-field": BASE + "\n    title: Other",
    "empty-field": HEAD + "  - id:",
    "empty-block-list-eof": BASE + "\n    depends_on: # later\n      # comment",
    "empty-block-list-closed": BASE + "\n    depends_on:\n    size: 2",
    "block-list": BASE + "\n    depends_on: # comment\n      - 'beta'\n      # gap\n\n      - gamma # dep\n    size: 9",
    "flow-list": BASE + "\n    depends_on: [beta, \"with: #chars\", 'it''s'] # list",
    "flow-empty": BASE + "\n    depends_on: [] # list",
    "flow-empty-tail": BASE + "\n    depends_on: []#oops",
    "flow-only-open": BASE + "\n    depends_on: [",
    "flow-wants-list": BASE + "\n    depends_on: beta",
    "flow-plain-unterminated": BASE + "\n    depends_on: [beta",
    "flow-quoted-no-close": BASE + '\n    depends_on: ["beta"',
    "flow-quoted-bad-delimiter": BASE + '\n    depends_on: ["beta" ]',
    "flow-close-tail": BASE + "\n    depends_on: [beta] extra",
    "flow-comma-no-space": BASE + "\n    depends_on: [beta,gamma]",
    "flow-empty-entry": BASE + "\n    depends_on: [beta, ]",
    "flow-empty-middle": BASE + "\n    depends_on: [beta, , gamma]",
    "flow-comma-two-spaces": BASE + "\n    depends_on: [beta,  gamma]",
    "flow-empty-first": BASE + "\n    depends_on: [, beta]",
    "flow-plain-space": BASE + "\n    depends_on: [beta , gamma]",
    "flow-space-after-open": BASE + "\n    depends_on: [ beta]",
    "flow-colon": BASE + "\n    depends_on: [beta:gamma]",
    "flow-question": BASE + "\n    depends_on: [beta?gamma]",
    "flow-hash": BASE + "\n    depends_on: [beta # gamma]",
    "flow-quoted-empty": BASE + "\n    depends_on: ['', \"\"]",
    "trailing-space": BASE + " \n",
    "space-only-line": BASE + "\n \n",
    "preflight-before-grammar": "malformed\n# tab\t",
    "bom-text": "\ufeff" + BASE,
    "bom-after-start": "# first\n# \ufeff\n" + BASE,
    "crlf": BASE.replace("\n", "\r\n"),
    "tab": "# 🦀\t\n" + BASE,
    "relative-lines": "\n# start\nitems:\n  # gap\n  - order: 999999\n    title: Éclair\n    id: alpha\n\nversion: 1",
    "size-max": BASE + "\n    size: 999999",
    "integer-zero": "version: 0 # zero\nitems: []",
    "integer-six": "version: 999999\nitems: []",
    "integer-seven-digits": "version: 1000000\nitems: []",
    "integer-leading-zero": "version: 01\nitems: []",
    "integer-plus": "version: +1\nitems: []",
    "integer-minus": "version: -1\nitems: []",
    "integer-huge": "version: " + "9" * 800 + "\nitems: []",
    "integer-unicode": "version: ١\nitems: []",
    "integer-double-space-comment": "version: 1  # two\nitems: []",
    "integer-quoted": 'version: "1"\nitems: []',
    "bytes-ok": b64(BASE.encode()),
    "bytes-bom": b64(b"\xef\xbb\xbf\xff"),
    "bytes-invalid-start": b64(b"\xff\n"),
    "bytes-invalid-second": b64(b"# first\n\xe2\x82\n"),
    "bytes-encoded-surrogate": b64(b"# first\n# \xed\xa0\x80"),
    "bytes-invalid-overlong": b64(b"# first\n# \xc0\xaf"),
    "limit-lines": {"repeat": ["\n", 2001]},
    "limit-lines-boundary": {"repeat": ["\n", 2000]},
    "limit-bytes": {"repeat": ["🦀", 65537]},
    "limit-bytes-boundary": {"repeat": ["🦀", 65536]},
    "limit-line-chars": "# " + "🦀" * 999,
    "limit-line-chars-boundary": "# " + "🦀" * 998 + "\n" + BASE,
}.items():
    parse(name, text)

for code in (0x0, 0x1f, 0x7f, 0x80, 0x85, 0x9f, 0xa0, 0xd7ff, 0xd800,
             0xdbff, 0xdc00, 0xdfff, 0xe000, 0xfffd, 0xfffe, 0xffff, 0x2028,
             0x2029, 0x10000, 0x10ffff):
    text = [*map(ord, "# first\n# "), code, *map(ord, "\n" + BASE)]
    parse(f"code-point-{code:04x}", {"points": text}, attributes=code == 0xd800)

for name, token in {
    "quoted-single": "'Don''t panic'",
    "quoted-single-literal-slash": r"'a\q'",
    "quoted-double": r'"says \"hi\" and \\ here"',
    "quoted-empty": "''",
    "quoted-with-comment": '"a # b" # note',
    "quoted-open": '"unfinished',
    "quoted-single-open": "'unfinished",
    "quoted-unknown-escape": r'"a\n"',
    "quoted-terminal-slash": '"a' + "\\",
    "quoted-tail": '"ok" trailing',
    "quoted-comment-two-spaces": '"ok"  # comment',
    "scalar-lists": "[alpha]",
    "plain-anchor": "&ref",
    "plain-alias": "*ref",
    "plain-tag": "!tag",
    "plain-literal": "|",
    "plain-folded": ">",
    "plain-mapping": "{a: b}",
    "plain-percent": "%",
    "plain-at": "@value",
    "plain-grave": "`value",
    "plain-nonletter": "123",
    "plain-unicode-mark": "\u0345x",
    "plain-unicode-letter-number": "\u2160x",
    "plain-unicode-letter": "\U00010400x",
    "plain-unicode-uncased": "商品",
    "plain-reserved": "TrUe",
    "plain-colon-space": "Word: more",
    "plain-colon-end": "Word:",
    "plain-colon-internal": "Word:more",
    "plain-hash": "Word#more",
    "plain-comment-extra-space": "Word  # comment",
    "plain-bracket-open": "Word[",
    "plain-bracket-close": "Word]",
    "plain-brace-open": "Word{",
    "plain-brace-close": "Word}",
    "plain-comma": "Word,",
}.items():
    parse(name, BASE.replace("title: Alpha", f"title: {token}"))


FILES = {
    "docs/items/Real.md": "# item\n",
    "docs/items/dir/page.md": "# nested\n",
    "docs/items/link.md": {"symlink": "Real.md"},
    "docs/items/broken.md": {"symlink": "none.md"},
    "docs/items/link-dir": {"symlink": "dir"},
    "docs/items/outside.md": {"symlink": "../../../../escape.md"},
    "other.md": "other\n",
}
for name, rel in {
    "empty": "", "null": None, "non-string": {}, "absolute": "/elsewhere",
    "backslash": "docs\\items\\Real.md", "empty-segment": "docs//items/Real.md",
    "dot": "docs/./items/Real.md", "dotdot": "docs/../other.md",
    "git": ".GIT/file", "ai-review": ".AI-REVIEW/file", "nested-git": "docs/.git",
    "git-prefix": ".github/file", "control": "x\x00", "c0": "a\x1f",
    "del": "a\x7f", "c1": "a\x9f", "nbsp": "a\xa0", "space": "a b",
    "ok": "docs/items/Real.md", "missing": "docs/items/missing.md",
    "case-only": "docs/items/real.md", "symlink": "docs/items/link.md",
    "broken-symlink": "docs/items/broken.md", "ancestor-symlink": "docs/items/link-dir/page.md",
    "escaping-symlink": "docs/items/outside.md", "not-directory": "other.md/file",
    "absolute-before-control": "/x\x1f", "control-before-segment": "a//b\x85",
}.items():
    fixture = FILES if name in {"ok", "missing", "case-only", "symlink", "broken-symlink",
                               "ancestor-symlink", "escaping-symlink", "not-directory"} else None
    add("path", name, ".", rel, files=fixture)
add("path", "unlisted-thread", "/proc", None, unlisted=True)
add("path", "empty-root", "", "docs/items/Real.md", files=FILES)
add("path", "list-permission", ".", "docs/items/Real.md", files=FILES, chmod={"docs": "0o111"})
add("path", "lstat-permission", ".", "docs/items/Real.md", files=FILES, chmod={"docs": "0o000"})

for name, text in {
    "valid": BASE,
    "valid-bytes": b64(BASE.encode()),
    "bytes-failure": b64(b"# first\n\xff"),
    "parser-failure": BASE + "\n    title: Other",
    "parser-failure-attributes": BASE + "\n    title: Other",
    "schema-failure": BASE.replace("version: 1", "version: 2"),
    "size-and-order": BASE.replace("order: 1", "order: 0") + "\n    size: 100",
    "size-zero": BASE + "\n    size: 0",
    "size-boundary": BASE + "\n    size: 99",
    "title-empty": BASE.replace("title: Alpha", "title: ''"),
    "title-200": BASE.replace("Alpha", '"' + "🦀" * 200 + '"'),
    "title-201": BASE.replace("Alpha", "É" * 201),
    "invalid-id": BASE.replace("id: alpha", "id: UPPER"),
    "too-long-id": BASE.replace("id: alpha", "id: " + "a" * 65),
    "id-64": BASE.replace("id: alpha", "id: " + "a" * 64),
    "unknown-status": BASE.replace("status: next", "status: other"),
    "missing-fields": HEAD + "  - size: 5",
    "release-not-done": BASE + '\n    release: "v1"',
    "release-malformed": BASE.replace("status: next", "status: done") + '\n    release: "_not-allowed"',
    "release-length": BASE.replace("status: next", "status: done") + "\n    release: " + "v" * 41,
    "release-valid": BASE.replace("status: next", "status: done") + "\n    release: v1.2+beta-3_foo",
    "duplicates": BASE + "\n" + ITEM,
    "unknown-dependency": BASE + "\n    depends_on: [beta]",
    "duplicate-dependency": BASE + "\n    depends_on: [beta, beta]",
    "self-loop": BASE + "\n    depends_on: [alpha]\n    size: 0",
    "two-cycle": BASE + "\n    depends_on: [beta]\n" + ITEM.replace("alpha", "beta").replace("order: 1", "order: 2") + "\n    depends_on: [alpha]",
    "ten-violations": HEAD + "  - size: 0\n    detail: 'bad space'\n  - size: 1",
    "truncated-violations": HEAD + "  - size: 0\n" * 4,
}.items():
    extra = {"attributes": True} if name in {"parser-failure-attributes", "truncated-violations", "self-loop"} else {}
    args = [text] if name == "schema-failure" else [text, ".", "docs/backlog.yml"]
    add("parse_and_validate", name, *args, **extra)

for name, detail in {
    "empty": "", "bad-chars": "docs/items/é.md", "no-prefix": "other.md",
    "prefix-only": "docs/items/", "absent": "docs/items/absent.md",
    "regular": "docs/items/Real.md", "directory": "docs/items/dir",
    "symlink": "docs/items/link.md", "ancestor": "docs/items/link-dir/page.md",
    "wrong-case": "docs/items/real.md", "outside": "../other.md",
    "absolute": "/outside.md", "protected": ".Git/other.md", "lstat-error": "other.md/nested",
}.items():
    add("parse_and_validate", f"detail-{name}", BASE + f"\n    detail: '{detail}'", files=FILES)


def item(id, order, status="next", **extra):
    return {"id": id, "title": f"Item {id}", "order": order, "status": status, **extra}


def data(*items):
    return {"version": 1, "items": list(items)}


def lines(*items):
    return {"item": [{"_item": i * 5 + 3, "depends_on": i * 5 + 7, **il}
                     for i, il in enumerate(items)], "version": 1, "items": 2}


add("validate", "empty-dicts", {}, {}, attributes=True)
add("validate", "version-bool", {"version": True}, {})
add("validate", "zip-truncates", data({}), {})
add("validate", "detail-not-string", data(item("a", 1, detail=0)), lines({}), attributes=True)
add("validate", "out-of-range-order", data(item("a", 10 ** 200)), lines({}))
add("validate", "order-bool-duplicate", data(item("a", True), item("b", 1)), lines({}, {}))
add("validate", "cycle-dep-line-fallback", data(item("a", 1, depends_on=["a"])),
    {"item": [{"_item": 3}], "version": 1}, attributes=True)
add("validate", "cycle-no-lines", data(item("a", 1, depends_on=["a"])), {}, attributes=True)
add("validate", "non-string-edge", data(item("a", 1, depends_on=[1, 1, True])), lines({}))
add("validate", "last-duplicate-overrides-edges",
    data(item("a", 1, depends_on=["a"]), item("a", 2)), lines({}, {}))
add("validate", "dfs-finished-neighbor",
    data(item("a", 1), item("b", 2, depends_on=["a", "missing"])), lines({}, {}))
add("validate", "dfs-cycle-order",
    data(item("a", 1, depends_on=["c", "b"]), item("b", 2, depends_on=["a"]),
         item("c", 3, depends_on=["a"])), lines({}, {}, {}))
n = 1100
chain = [item(f"node-{i}", i + 1, depends_on=[f"node-{i + 1}"] if i + 1 < n else [])
         for i in range(n)]
add("validate", "long-chain", data(*chain), lines(*([{}] * n)))
chain_cycle = [*chain[:-1], {**chain[-1], "depends_on": [f"node-{n - 2}"]}]
add("validate", "long-chain-cycle", data(*chain_cycle), lines(*([{}] * n)))

statuses = ("idea", "next", "in-progress", "done")
for target in statuses:
    for dependency in statuses:
        add("select", f"{target}-depends-on-{dependency}",
            data(item("target", 2, target, depends_on=["dep"]),
                 item("dep", 1, dependency, depends_on=["outside"] if dependency != "done" else [])))
for name, value in {
    "empty": data(),
    "waiting": data(item("a", 2, depends_on=["c", "b"]),
                    item("b", 1, "in-progress", depends_on=["c"]), item("c", 3, "idea")),
    "missing-dependency": data(item("a", 1, depends_on=["missing"])),
    "in-progress-first": data(item("a", 1), item("b", 2, "in-progress")),
    "progress-tie": data(item("b", 2, "in-progress"), item("a", 2, "in-progress"),
                         item("c", 1, "in-progress")),
    "next-tie": data(item("b", 2), item("a", 2)),
    "warn-and-choose": data(item("a", 1, "in-progress", depends_on=["d", "x"]),
                            item("b", 2, "in-progress", depends_on=["x"]),
                            item("c", 3, size=1, detail="docs/items/Real.md", release="secret"),
                            item("d", 5, "idea"), item("x", 4, "idea")),
    "duplicate-id-last-status": data(item("a", 1, "in-progress", depends_on=["b"]),
                                     item("b", 2, "idea"), item("b", 3, "done")),
}.items():
    add("select", name, value, attributes=name in {"empty", "waiting"})

for name, text, id, status, release in [
    ("plain", BASE, "alpha", "in-progress", None),
    ("single-quote-comment", BASE.replace("status: next", "status: 'next' # comment"), "alpha", "done", None),
    ("double-quote-comment", BASE.replace("status: next", 'status: "next" # comment'), "alpha", "done", "v2"),
    ("insert-before-title", HEAD + "  - status: next\n    title: Other\n    id: alpha", "alpha", "done", "v2"),
    ("insert-with-final-newline", BASE + "\n", "alpha", "done", "v2"),
    ("insert-with-blank-lines", BASE + "\n\n# last\n", "alpha", "done", "v2"),
    ("plain-comment", BASE.replace("status: next", "status: next # keep"), "alpha", "done", None),
    ("replace-release", BASE.replace("status: next", "status: done") + "\n    release: 'v1' # old", "alpha", "done", "v2"),
    ("replace-release-plain", BASE + "\n    release: v1 # old", "alpha", "done", "v2"),
    ("noop", BASE.replace("status: next", "status: 'next' # preserve"), "alpha", "next", None),
    ("noop-release", BASE.replace("status: next", "status: done") + "\n    release: 'v1' # keep", "alpha", "done", "v1"),
    ("same-release-with-status-change", BASE + "\n    release: 'v1' # keep", "alpha", "done", "v1"),
    ("unselected-item", BASE + "\n" + ITEM.replace("alpha", "second"), "second", "idea", None),
    ("unknown-before-invalid", BASE, "missing", "bad", None),
    ("bad-status", BASE, "alpha", "bad", None),
    ("release-not-done", BASE, "alpha", "next", "v1"),
    ("release-invalid", BASE, "alpha", "done", "no spaces"),
    ("release-present", BASE + "\n    release: v1", "alpha", "next", None),
    ("reparse-breaks", BASE, "alpha", "done", "v1\n"),
]:
    add("edit", name, text, id, status, release, attributes=name == "unknown-before-invalid")
add("edit", "additional-changes", BASE.replace("title: Alpha", "title: Other"), "alpha", "done",
    parsed=[data(item("alpha", 1)), {"item": [{"status": 6}]}])
add("edit", "missing-value-span", BASE.replace("status: next", "state: next"), "alpha", "done",
    parsed=[data(item("alpha", 1)), {"item": [{"status": 6}]}])
add("edit", "empty-value-span", BASE.replace("status: next", "status: "), "alpha", "done",
    parsed=[data(item("alpha", 1)), {"item": [{"status": 6}]}])

for name, value, file, roadmap in [
    ("empty", data(), "docs/backlog.yaml", "docs/ROADMAP.md"),
    ("all-fields", data(item("c", 3, "done", release="r1.2", title="A \\ | [ ] < > ` 🦀", size=5,
                             depends_on=["a", "b"], detail="docs/items/a.md"),
                        item("a", 1, "idea"), item("d", 4, "done"), item("b", 2, "in-progress"),
                        item("e", 5, "next", detail="", release="ignored")),
     "docs/backlog.yaml", "docs/pages/ROADMAP.md"),
    ("root-roadmap", data(item("a", 1, detail="docs/items/a.md")), "backlog.yaml", "ROADMAP.md"),
    ("relative-normalize", data(item("a", 1, detail="docs/items/../pages/./nested//a.md")),
     "backlog.yaml", "docs/pages/extra/../ROADMAP.md"),
    ("same-directory", data(item("a", 1, detail="docs")), "backlog.yaml", "docs/ROADMAP.md"),
    ("absolute", data(item("a", 1, detail="/one/items/a.md")), "backlog.yaml", "//one/docs/ROADMAP.md"),
    ("equal-orders", data(item("b", 1), item("a", 1)), "backlog.yaml", "ROADMAP.md"),
    ("refuse-comment-close", data(), "bad-->path", "ROADMAP.md"),
    ("refuse-newline", data(), "bad\npath", "ROADMAP.md"),
    ("unknown-status", data(item("a", 1, "bogus")), "backlog.yaml", "ROADMAP.md"),
]:
    add("roadmap", name, value, file, roadmap, attributes=name == "refuse-comment-close")


def main():
    directory = Path(sys.argv[1])
    for cid, (case, files) in sorted(CASES.items()):
        path = directory / cid
        path.mkdir(parents=True, exist_ok=True)
        (path / "case.json").write_text(json.dumps(case, indent=2, ensure_ascii=False) + "\n")
        if files is not None and not (path / "input").exists():
            store_tree(path / "input", files)
    print(f"{len(CASES)} BK1 cases")


if __name__ == "__main__":
    main()
