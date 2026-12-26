#!/usr/bin/env python3
"""Write the m3-* cases: `source.py`, without its transfers from a URL.

    gen_m3_cases.py           write every case.json and input tree
    gen_m3_cases.py --check   exit 1 when the committed ones differ

It never touches expected/: record a new case with `parity.py record`.
"""
import argparse
import hashlib
import json
import shutil
import sys
import tempfile
from pathlib import Path

COMPONENT = Path(__file__).resolve().parent.parent
CASES = COMPONENT / "cases"
RELEASES = COMPONENT / "fixtures/releases"
sys.path[:0] = [str(COMPONENT.parents[1])]
import parity  # noqa: E402

FOUND = {}
#: The umask and the temporary directory that `source_wrappers.run` sets for Python.
SHIM = ["sh", "-c", 'umask 022; TMPDIR="$PWD/tmp" exec "$0"', "{RUST_TARGET}/workflow-manager-parity-shim"]
OLD, NEW = "90.1.0", "90.2.0"
ENTRY = f"cache/{OLD}"
ARCHIVE, MANIFEST = f"workflow-{OLD}.tar.gz", f"workflow-{OLD}.manifest.json"
PINS = (COMPONENT / "fixtures/pins.json").read_text("utf-8")
NO_PINS = json.dumps({"schema_version": 1, "repository": "parity/synthetic", "releases": {}})
GITHUB = "https://api.github.com/repos/parity/synthetic/releases?per_page=100"
TEMPLATE = "https://example.invalid/{version}"

#: Every path with its mode, type and link target, and every file's digest. A name that is random,
#: and the working directory in SOURCE, are replaced.
LISTING = ("export LC_ALL=C; { find . -mindepth 1 -printf '%m %y %P %l\\n'; "
           "find . -type f ! -name SOURCE -exec sha256sum {} +; cat cache/*/SOURCE; } 2>/dev/null "
           "| sed -E \"s/(workflow-release-|\\.90\\.[12]\\.0\\.)[a-z0-9_]{8}/\\1RANDOM/g; s|$PWD|CWD|g\" | sort")
#: Before the first listing: what the umask of the harness left.
START = "chmod -R go-w ."
FINALLY = "chmod -R u+rwX . && find . -mindepth 1 -delete"


def case(label, op, *args, files=None, shim=None, **extra):
    name = f"m3-{label}"
    assert name not in FOUND, name
    spec = {"id": name, "kind": "function",
            "function": {"python": "source_wrappers." + op, "rust_op": "source." + op,
                         "rust_shim": shim or ["{RUST_TARGET}/workflow-manager-parity-shim"]},
            "args": list(args)}
    if files:
        spec["cwd_tree"] = True
    FOUND[name] = ({**spec, **extra}, files or {})


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def package(version):
    folder = RELEASES / version
    return {f"source/{version}/{path.name}": path.read_bytes() for path in folder.iterdir()}


def sh(command):
    return {"call": "sh", "command": command}


def call(name, version=None, /, **fields):
    return {"call": name, **({} if version is None else {"version": version}), **fields}


def run(label, *steps, pinned=True, files=None, releases=(OLD,), paths=None, random="", closed=False, **fields):
    """One run. `paths` and `random` name the streams that show the working directory and a random
    name. `closed`: it depends on permissions, which root does not have."""
    defaults = {"start": START, "listing": LISTING, "finally": FINALLY, "root": "cache", "source": "source", "pins": "pins.json",
                "discover": not pinned}
    extra = {key: fields.pop(key) for key in ("defect",) if key in fields}
    if paths is None:
        paths = "" if pinned else "stdout stderr"
    normalize = [{"name": "tmp-paths", "where": f"{stream}:re:."} for stream in paths.split()]
    normalize += [{"name": "temporary-name", "where": f"{stream}:re:."} for stream in random.split()]
    if normalize:
        extra["normalize"] = normalize
    if closed:
        extra["chmod"] = {"pins.json": "0o644"}
    tree = {"pins.json": (PINS if pinned else NO_PINS).encode(), "tmp/.keep": b""}
    for version in releases:
        tree |= package(version)
    case(label, "run", defaults | fields, [*steps, sh(":")],
         files=tree | {path: data if isinstance(data, dict) else as_bytes(data) for path, data in (files or {}).items()},
         shim=SHIM, **extra)


def as_bytes(data):
    return data if isinstance(data, bytes) else data.encode("utf-8")


# ---------------------------------------------------------------- values

def values():
    case("constants", "constants")
    case("pins-published", "published_pins")
    case("log-once", "log_once", ["a", "b", "a", None, "a", "a", "\u00e9"])
    true = ("1", "true", "yes", " TRUE\t", "Yes\n", "\x1cyes\u2003", "0", "", "on", "y", "tru\u00e9", "\u212a")
    for number, value in enumerate(true):
        case(f"pinned-only-{number}", "pinned_only", False, {"WORKFLOW_MANAGER_PINNED_ONLY": value})
    case("pinned-only-unset", "pinned_only", False, {})
    case("pinned-only-flag", "pinned_only", True, {"WORKFLOW_MANAGER_PINNED_ONLY": "0"})
    case("strict-version", "is_strict_version",
         ["1.2.3", "0.0.0", "10.20.30", "1" * 5000 + ".0.0", "01.2.3", "1.02.3", "1.2.03", "00.0.0", "1.2", "1.2.3.4",
          "", ".", "..", "1..3", "v1.2.3", "1.2.3\n", "\n1.2.3", " 1.2.3", "1.2.3 ", "-1.2.3", "+1.2.3", "1.2.x",
          "\u0661.2.3", "1.2.\u00b2", "1.2.3/..", "../1.2.3", "1.2.3\0", 123, None, True, ["1.2.3"], {"1.2.3": 1}])
    for label, version in {"text": "v1", "quote": "it's", "null": None, "number": 123, "list": ["1.2.3"], "bool": True,
                           "float": {"__float__": "1.5"}, "control": "a\n\x7f\u200b"}.items():
        for origin in ("option", "record"):
            case(f"not-a-version-{label}-{origin}", "not_a_version", version, origin)
    for label, manager in {"some": "1.0.0", "none": None, "empty": ""}.items():
        case(f"incompatible-{label}", "incompatible", "1.2.3", "9.0.0", manager)
    for number in (0, 3, 100):
        case(f"deadline-{number}", "deadline", number)


def pins():
    good = json.loads(PINS)

    def pin(label, content):
        case(f"pins-{label}", "load_pins", "pins.json", files={"pins.json": as_bytes(content)})

    def changed(label, **changes):
        pin(label, json.dumps({key: value for key, value in (good | changes).items() if value is not ...}))

    def release(label, version=OLD, **changes):
        entry = good["releases"][OLD] | {"archive": f"workflow-{version}.tar.gz"} | changes
        changed(label, releases={version: {key: value for key, value in entry.items() if value is not ...}})

    pin("good", PINS)
    changed("empty", releases={})
    changed("extra-keys", comment="x")
    for name in ("schema_version", "repository", "releases"):
        changed(f"no-{name}", **{name: ...})
    for number, schema in enumerate((2, "1", None, True, 1.0, 1.5, [1])):
        changed(f"schema-{number}", schema_version=schema)
    for number, repository in enumerate(("", None, 5, ["a"], "\u00e9/x")):
        changed(f"repository-{number}", repository=repository)
    for number, releases in enumerate((None, [], "x", 1, {OLD: None}, {OLD: "x"}, {OLD: []})):
        changed(f"releases-{number}", releases=releases)
    for name in ("archive", "sha256", "manifest_sha256"):
        release(f"no-{name}", **{name: ...})
        for number, value in enumerate((None, 5, "", "a" * 63, "a" * 65, "A" * 64, "g" * 64, "a" * 64 + "\n", "\u0661" * 64, ["x"])):
            release(f"{name}-{number}", **{name: value})
    release("odd-version", version="x-1")
    order = ["2.10.0", "2.9.0", "2.9", "10.0.0", "2.9.0-rc1", "a", "2_9_0"]
    changed("order", releases={v: good["releases"][OLD] | {"archive": f"workflow-{v}.tar.gz"} for v in order})
    changed("superscript-version", releases={"1.\u00b2": good["releases"][OLD] | {"archive": "workflow-1.\u00b2.tar.gz"}})
    pin("not-json", "{")
    pin("nothing", "")
    pin("list", "[]")
    pin("crlf", PINS.replace("\n", "\r\n"))
    pin("twice", PINS.replace('"repository": "parity/synthetic"', '"repository": 5, "repository": "last/wins"'))


def sources():
    env, default = "WORKFLOW_MANAGER_RELEASE_SOURCE", "https://github.com/RodrigoFAbreu/workflow/releases/download/v{version}/"
    for label, args in {
            "default": (None, {}), "option": ("a/b", {env: "c"}), "environment": (None, {env: "c/"}),
            "empty-option": ("", {env: "c"}), "empty": ("", {env: ""}), "spelled": (".//a/../b/.", {}),
            "root": ("//x", {}), "no-field": ("https://x/", {}), "no-field-quote": ("https://x/'\"\n", {}),
            "file": ("file:///x/{version}", {}), "http": ("http://example.invalid/{version}", {}),
            "loopback": (None, {env: "http://127.0.0.1:1/{version}"}), "ftp": ("ftp://localhost/{version}", {}),
            "port-field": ("http://localhost:{version}/", {}), "host-field": ("http://localhost{version}/", {}),
            "bad-brackets": ("http://[::1/{version}", {})}.items():
        case(f"select-{label}", "select", *args)
    for label, args in {
            "default": (default, "1.2.3", "SHA256SUMS"), "directory": ("a//b/", "1.2.3", "x.tar.gz"),
            "slashes": ("https://x/{version}///", "1.2.3", "a"), "twice": ("file:///{version}/{version}", "1.2.3", "a"),
            "quoted": ("https://x/{version}", "1.2.3", "a b/\u00e9~%?#+"), "query": ("https://x/{version}?a=/", "1.2.3", "a"),
            "not-a-version": ("https://x/{version}", "../1", "a"), "not-a-version-directory": ("d", "", "a"),
            "current": (".", "1.2.3", "a"), "root": ("/", "1.2.3", "a")}.items():
        case(f"location-{label}", "location", *args)
    hosts = ["localhost", "LOCALHOST", "LocalHost:80", "localhost.", "localhost.example.invalid", "example.invalid", "",
             "127.0.0.1", "127.0.0.1:8", "127.255.0.9", "128.0.0.1", "127.1", "127.0.0.01", "127.0.0.256", "0127.0.0.1",
             "2130706433", "0x7f.0.0.1", "0.0.0.0", "127.0.0.1.", "\u066127.0.0.1", "[::1]", "[::1]:8", "[::1]x", "x[::1]",
             "[::1", "::1]", "[::2]", "[0:0:0:0:0:0:0:1]", "[::ffff:127.0.0.1]", "[::ffff:128.0.0.1]", "[::127.0.0.1]",
             "[::1%lo]", "[::1%25lo]", "[::1%]", "[::1%a%b]", "[127.0.0.1]", "[v1.x]", "[v.x]", "[V1f.]", "[vg.x]", "[]",
             "[localhost]", "[::1]:x", "[0::0::1]", "[1:2:3:4:5:6:7:8:9]", "u@localhost", "localhost@example.invalid",
             "example.invalid@localhost", "u:p@127.0.0.1:1", "a@b@localhost", "localhost:1:2", "[::1]@localhost",
             "localhost\\@example.invalid", "example.invalid\\@localhost", "local\thost", "loca\nlhost", "localhost ",
             " localhost", "localhost%", "localhost%x", "localhost\0", "\u24db\u24de\u24d2\u24d0\u24db\u24d7\u24de\u24e2\u24e3",
             "a\u2100b", "a\uff0fb", "a\uff20localhost", "l\u00f6calhost", "\u212alocalhost", "a\uff1ab"]
    urls = [f"http://{host}/{{version}}" for host in hosts]
    urls += [f"https://{host}/" for host in ("example.invalid", "[::1", "[x]", "a\uff0fb", "")]
    urls += ["http:/localhost/", "http:localhost", "http:///localhost", "http://localhost?x", "http://localhost#x",
             "http://localhost;x", "HTTP://LOCALHOST/", "HtTpS://x", " http://localhost", "\x00\x1f https://x", "\u00a0https://x",
             "ht\ntps://x", "https ://x", "1https://x", "+https://x", "h+t.t-p://localhost", "://x", "//localhost", "", "x",
             "file://x", "file:x", "FILE:", "ftp://localhost", "javascript://localhost", "http://localhost\\x", "\u017fhttp://x",
             "https:", "http://evil.invalid?@localhost", "http://evil.invalid#@localhost", "http://evil.invalid/@localhost"]
    case("urls", "check_urls", urls)
    cache, xdg = "WORKFLOW_MANAGER_RELEASE_CACHE", "XDG_CACHE_HOME"
    for label, args in {"option": ("a//b", {cache: "c", xdg: "x"}), "environment": (None, {cache: "c/.", xdg: "x"}),
                        "xdg": ("", {cache: "", xdg: "x"}), "xdg-root": (None, {xdg: "/"})}.items():
        case(f"cache-root-{label}", "cache_root", *args)
    case("cache-root-home", "cache_root", None, {xdg: ""}, normalize=[{"name": "tmp-paths", "where": "stdout:re:."}])


def parsers():
    a, m = "workflow-1.2.3.tar.gz", "workflow-1.2.3.manifest.json"
    one, two = f"{'a' * 64}  {a}", f"{'b' * 64}  {m}"
    for label, text in {
            "good": f"{one}\n{two}\n", "swapped": f"{two}\n{one}", "crlf": f"{one}\r\n{two}\r\n", "separators": f"{one}\x1c{two}\u2028",
            "empty": "", "blank-line": f"{one}\n\n{two}\n", "one": one, "extra": f"{one}\n{two}\n{'c' * 64}  other\n",
            "other": f"{one}\n{'c' * 64}  \u00e9'\n", "twice": f"{one}\n{two}\n{one}\n", "other-twice": f"{'c' * 64}  x\n" * 2,
            "upper-case": f"{one.replace('a' * 64, 'A' * 64)}\n{two}", "short": f"{one[1:]}\n{two}", "one-space": one.replace("  ", " "),
            "three-spaces": one.replace("  ", "   "), "star": one.replace("  ", " *"), "tab": one.replace("  ", "\t"),
            "space-in-name": f"{'a' * 64}  a b", "trailing-space": one + " ", "leading-space": " " + one, "no-name": "a" * 64 + "  ",
            "nbsp": f"{'a' * 64}  a\u00a0b", "zero-width": f"{'a' * 64}  a\u200bb", "garbage": "it's \"x\"\t\x7f"}.items():
        case(f"sums-{label}", "derive_pin", "1.2.3", text)
    case("sums-parsed", "parse_sums_text", f"{one}\n{'c' * 64}  \u00e9\n", "NAME")
    case("sums-parsed-nothing", "parse_sums_text", "", "NAME")
    case("sums-parsed-malformed", "parse_sums_text", "x", "NAME")

    def release(version, **changes):
        names = ("SHA256SUMS", f"workflow-{version}.tar.gz", f"workflow-{version}.manifest.json")
        entry = {"tag_name": f"v{version}", "draft": False, "prerelease": False, "immutable": True,
                 "assets": [{"name": name} for name in names]} | changes
        return {key: value for key, value in entry.items() if value is not ...}

    def listing(label, *entries, **extra):
        case(f"listing-{label}", "parse_github_listing", json.dumps(list(entries)), **extra)

    listing("order", *(release(v) for v in ("1.10.0", "1.9.0", "1.2.3", "1.9.0", "0.0.0")))
    recorded = (COMPONENT / "fixtures/github_releases_listing.json").read_text("utf-8")
    case("listing-recorded", "parse_github_listing", recorded)
    listing("tags", *(release("1.2.3", tag_name=tag) for tag in (
        "1.2.3", "V1.2.3", "v1.2", "v1.2.3-rc", "v01.2.3", "vv1.2.3", "v1.2.3\n", "", None, 5, ["v1.2.3"], "v1.2.4", ...)))
    listing("flags", *(release(f"1.0.{n}", **change) for n, change in enumerate((
        {"draft": True}, {"draft": 1}, {"draft": "no"}, {"draft": None}, {"draft": 0}, {"draft": ...}, {"draft": []},
        {"prerelease": True}, {"prerelease": {"a": 1}}, {"prerelease": ...}, {"immutable": False}, {"immutable": 1},
        {"immutable": "true"}, {"immutable": None}, {"immutable": ...}))))
    listing("assets", *(release(f"1.0.{n}", assets=assets) for n, assets in enumerate((
        ..., None, [], {}, "x", [{"name": "SHA256SUMS"}], [None, 5, "SHA256SUMS", ["x"], {}, {"name": None}],
        [*release("1.0.7")["assets"], {"name": "more"}, {"name": 5}, "x"], [*release("1.0.7")["assets"]]))))
    listing("not-objects", None, 5, "x", [], {}, release("1.2.3"))
    listing("rejected-and-listed", release("1.2.3", immutable=False), release("1.2.4", assets=[]), release("1.2.3", assets=[]),
            release("1.2.3"))
    listing("99", *(release(f"1.0.{n}") for n in range(99)))
    listing("100", *([{}] * 100))
    listing("101", *([{}] * 101))
    listing("unhashable-name", release("1.2.3", assets=[{"name": ["x"]}]))
    listing("unhashable-name-object", release("1.2.3", assets=[{"name": {"x": 1}}]))
    listing("long-number", release("1.0." + "9" * 4301))
    for label, text in {"nothing": "", "truncated": '[{"tag_name": ', "object": "{}", "text": '"x"', "null": "null", "words": "not json",
                        "mark": "\ufeff[]", "utf-16": "[\0]\0", "utf-16-broken": "[\0]\0\0", "long-integer": "[" + "9" * 4301 + "]"}.items():
        case(f"listing-{label}", "parse_github_listing", text)
    case("listing-lone-surrogate", "parse_github_listing", '[{"body": "\\ud800"}]', defect="DIV-LONE-SURROGATE")
    case("listing-deep", "parse_github_listing", "[" * 1002 + "]" * 1002, defect="DIV-NESTING")


# ------------------------------------------------------------------ cache

RESUM = f"(cd source/{OLD} && sha256sum workflow-* > SHA256SUMS)"
TREE = f"{ENTRY}/tree"
SCRIPT = f"{TREE}/payload/scripts/parity-tool.sh"

ALTERED = (f"old=$(sha256sum < {SCRIPT} | cut -c1-64) && echo >> {SCRIPT} && grep -q $old {TREE}/manifest.json && "
           f"sed -i s/$old/$(sha256sum < {SCRIPT} | cut -c1-64)/ {TREE}/manifest.json")
DAMAGE = {
    "complete-missing": f"rm {ENTRY}/complete", "complete-other": f"echo x > {ENTRY}/complete",
    "complete-spaces": f"printf ' \\r\\n%s\\034' $(cat {ENTRY}/complete) > {ENTRY}/x && mv {ENTRY}/x {ENTRY}/complete",
    "complete-not-utf-8": f"printf '\\377' >> {ENTRY}/complete",
    "complete-directory": f"rm {ENTRY}/complete && mkdir {ENTRY}/complete",
    "archive-changed": f"echo >> {ENTRY}/{ARCHIVE}", "archive-missing": f"rm {ENTRY}/{ARCHIVE}",
    "archive-link": f"mv {ENTRY}/{ARCHIVE} moved && ln -s ../../moved {ENTRY}/{ARCHIVE}",
    "manifest-asset-missing": f"rm {ENTRY}/{MANIFEST}",
    "manifest-changed": f"echo >> {TREE}/manifest.json", "manifest-missing": f"rm {TREE}/manifest.json",
    "manifest-link": f"mv {TREE}/manifest.json moved && ln -s ../../../moved {TREE}/manifest.json",
    "file-changed": f"echo >> {SCRIPT}", "file-missing": f"rm {SCRIPT}", "file-added": f"touch {TREE}/added",
    "file-link": f"mv {SCRIPT} moved && ln -s ../../../../../moved {SCRIPT}",
    "folder-link": f"mv {TREE}/payload moved && ln -s ../../../moved {TREE}/payload",
    "mode": f"chmod 644 {SCRIPT}", "tree-missing": f"rm -r {TREE}", "tree-link": f"mv {TREE} moved && ln -s ../../moved {TREE}",
    "entry-file": f"rm -r {ENTRY} && echo x > {ENTRY}", "entry-dangling": f"rm -r {ENTRY} && ln -s none {ENTRY}",
    "entry-empty": f"rm -r {ENTRY} && mkdir {ENTRY}", "entry-link": f"mv {ENTRY} moved && ln -s ../moved {ENTRY}",
    "entry-link-broken": f"mv {ENTRY} moved && rm moved/complete && ln -s ../moved {ENTRY}",
    "sums-missing": f"rm {ENTRY}/SHA256SUMS", "sums-repeated": f"head -1 {ENTRY}/SHA256SUMS >> {ENTRY}/SHA256SUMS",
    "sums-other": f"sed -i s/^./0/ {ENTRY}/SHA256SUMS",
    # The file and its digest in the tree's manifest agree again; then also in the manifest beside the tree.
    "file-and-manifest": ALTERED, "file-and-both-manifests": f"{ALTERED} && cp {TREE}/manifest.json {ENTRY}/{MANIFEST}",
}
RECORDS = {
    "missing": f"rm {ENTRY}/SOURCE", "empty": f": > {ENTRY}/SOURCE", "list": f"echo [] > {ENTRY}/SOURCE",
    "trust": f"sed -i s/discovered/pinned/ {ENTRY}/SOURCE", "from": f"sed -i s/source/other/ {ENTRY}/SOURCE",
    "from-null": f"""echo '{{"trust": "discovered", "from": null}}' > {ENTRY}/SOURCE""",
    "no-from": f"""echo '{{"trust": "discovered"}}' > {ENTRY}/SOURCE""",
    "directory": f"rm {ENTRY}/SOURCE && mkdir {ENTRY}/SOURCE",
}
LOOK = [call("cached", OLD), call("cached_manifest", OLD), call("known_local")]


def entries():
    for trust, pinned in (("pinned", True), ("discovered", False)):
        run(f"{trust}-resolve", *LOOK, call("resolve", OLD), *LOOK, call("resolve", OLD), sh("rm -r source"), call("resolve", OLD),
            pinned=pinned)
        run(f"{trust}-ensure", call("ensure", OLD), sh("rm -r source"), call("ensure", OLD), call("resolve", NEW), pinned=pinned, paths="")
        run(f"{trust}-read-only", call("resolve", OLD, read_only=True, parent="private"),
            call("resolve", OLD, read_only=True, parent="private"), pinned=pinned, files={"private/x": ""})
        for label, command in DAMAGE.items():
            run(f"{trust}-{label}", call("ensure", OLD), sh(command), *LOOK, call("resolve", OLD), pinned=pinned)
        run(f"{trust}-broken-offline", call("ensure", OLD), sh(f"rm {ENTRY}/complete; rm -r source"), call("resolve", OLD),
            pinned=pinned, paths="")
        offline = [step for name in ("complete-missing", "complete-other", "archive-changed", "file-changed", "file-added",
                                     "manifest-changed", "file-and-manifest", "file-and-both-manifests", "sums-missing")
                   for step in (call("ensure", OLD), sh(DAMAGE[name]), call("resolve", OLD, source="none"))]
        run(f"{trust}-each-broken-offline", *offline, pinned=pinned, paths="")
        run(f"{trust}-offline", call("resolve", OLD), pinned=pinned, releases=(), paths="")
        run(f"{trust}-no-source", call("resolve", OLD), call("ensure", OLD), sh(f"mkdir -p {ENTRY}"), call("resolve", OLD),
            pinned=pinned, source=None, paths="")
        run(f"{trust}-refused", call("resolve", OLD, needs="99.0.0"), call("ensure", OLD), sh(f"rm {ENTRY}/complete"),
            call("resolve", OLD, needs="99.0.0"), call("ensure", OLD), call("resolve", OLD, needs="99.0.0"), pinned=pinned)
    for label, command in RECORDS.items():
        run(f"record-{label}", call("ensure", OLD), sh(command), *LOOK, call("resolve", OLD), pinned=False)
    run("record-lone-surrogate", call("ensure", OLD), sh(f"""echo '{{"trust": "discovered", "from": "\\\\ud800"}}' > {ENTRY}/SOURCE"""),
        *LOOK, call("resolve", OLD), pinned=False)
    other = sh("cp -R source other")
    run("other-source", call("ensure", OLD), other, *(step | {"source": "other"} for step in LOOK),
        call("resolve", OLD, source="other"), call("cached", OLD), pinned=False)
    run("other-source-spelled", call("ensure", OLD), sh("ln -s source link"), call("cached", OLD, source="./x/../source/"),
        call("cached", OLD, source="link"), pinned=False, paths="")
    run("other-source-refused", call("ensure", OLD), other, call("resolve", OLD, source="other", needs="99.0.0"), call("cached", OLD),
        pinned=False, paths="")
    run("other-source-offline", call("ensure", OLD), call("resolve", OLD, source="none"), call("cached", OLD), pinned=False, paths="")
    run("other-source-broken", call("ensure", OLD), other, sh(f"echo >> {SCRIPT}"), call("resolve", OLD, source="other", needs="99.0.0"),
        pinned=False, paths="")
    run("other-source-fails", call("ensure", OLD), other, sh(f"echo >> other/{OLD}/{ARCHIVE}"), call("resolve", OLD, source="other"),
        call("cached", OLD), pinned=False, paths="")
    run("other-source-link", call("ensure", OLD), other, sh(DAMAGE["entry-link"]), call("resolve", OLD, source="other"), pinned=False)
    run("then-pinned", call("ensure", OLD, pins="none.json", discover=True), call("resolve", OLD), files={"none.json": NO_PINS})
    run("then-unpinned", call("ensure", OLD), call("cached", OLD, pins="none.json", discover=True),
        call("resolve", OLD, pins="none.json", discover=True), files={"none.json": NO_PINS}, paths="stdout stderr")
    run("then-pinned-only", call("ensure", OLD), *(step | {"discover": False} for step in [*LOOK, call("resolve", OLD), call("ensure", OLD)]),
        pinned=False, paths="")
    run("pin-disagrees", call("resolve", NEW), call("resolve", OLD), files={
        "pins.json": json.dumps({"schema_version": 1, "repository": "a/b", "releases": {OLD: {
            "archive": ARCHIVE, "sha256": "0" * 64, "manifest_sha256": "1" * 64}}})})
    run("pinned-with-discovery", call("ensure", OLD), call("known_local"), call("resolve", OLD), discover=True, releases=(OLD, NEW))
    run("noted-once", call("resolve", OLD), call("resolve", OLD), call("resolve", NEW), pinned=False, releases=(OLD, NEW))
    names = ["1.0.0", "01.0.0", "x", "1.0.0.lock", ".1.0.0.x", "1.2"]
    run("known-names", sh("; ".join(f"cp -R {ENTRY} cache/{name}" for name in names)), call("known_local"),
        files={f"{ENTRY}/x": ""}, pinned=False, paths="")
    run("known-root-file", *LOOK, files={"cache": "x"}, pinned=False, paths="")
    run("known-root-closed", call("ensure", OLD), sh("chmod 300 cache"), *LOOK, pinned=False, paths="", closed=True)


def fetches():
    commands = {
        "no-sums": f"rm source/{OLD}/SHA256SUMS", "no-archive": f"rm source/{OLD}/{ARCHIVE}", "no-manifest": f"rm source/{OLD}/{MANIFEST}",
        "sums-directory": f"cd source/{OLD} && rm SHA256SUMS && mkdir SHA256SUMS",
        "archive-directory": f"cd source/{OLD} && rm {ARCHIVE} && mkdir {ARCHIVE}",
        "archive-link": f"cd source/{OLD} && mv {ARCHIVE} x && ln -s x {ARCHIVE}",
        "sums-malformed": f"echo x >> source/{OLD}/SHA256SUMS", "sums-empty": f": > source/{OLD}/SHA256SUMS",
        "sums-extra": f"echo {'0' * 64}'  other' >> source/{OLD}/SHA256SUMS",
        "sums-twice": f"head -1 source/{OLD}/SHA256SUMS >> source/{OLD}/SHA256SUMS",
        "sums-without-archive": f"sed -i /tar.gz/d source/{OLD}/SHA256SUMS",
        "sums-without-manifest": f"sed -i /manifest/d source/{OLD}/SHA256SUMS",
        "sums-not-utf-8": f"printf '%064d  \\377\\n' 0 >> source/{OLD}/SHA256SUMS",
        "sums-large": f"yes | head -c 1048577 > source/{OLD}/SHA256SUMS",
        "archive-changed": f"echo >> source/{OLD}/{ARCHIVE}", "manifest-changed": f"echo >> source/{OLD}/{MANIFEST}",
        "archive-republished": f"echo >> source/{OLD}/{ARCHIVE}; {RESUM}",
        "manifest-republished": f"echo >> source/{OLD}/{MANIFEST}; {RESUM}",
        "archive-of-another": f"cp source/{NEW}/workflow-{NEW}.tar.gz source/{OLD}/{ARCHIVE}; {RESUM}",
        "release-of-another": f"cp source/{NEW}/workflow-{NEW}.tar.gz source/{OLD}/{ARCHIVE}; "
                              f"cp source/{NEW}/workflow-{NEW}.manifest.json source/{OLD}/{MANIFEST}; {RESUM}",
        "archive-large": f"truncate -s 67108865 source/{OLD}/{ARCHIVE}",
    }
    for trust, pinned in (("pinned", True), ("discovered", False)):
        for label, command in commands.items():
            good = {"archive-link", "archive-republished"} | ({"sums-extra", "sums-not-utf-8"} if pinned else set())
            run(f"fetch-{trust}-{label}", sh(command), call("resolve", OLD), pinned=pinned, releases=(OLD, NEW) if "another" in label else (OLD,),
                random="stdout" if "of-another" in label and not pinned else "", paths="" if pinned else "stdout stderr" if label in good else "stdout" if "of-another" in label else "")
    run("fetch-closed", sh(f"chmod 0 source/{OLD}/{ARCHIVE}"), call("resolve", OLD), closed=True)
    run("copy", call("fetch", OLD, name=ARCHIVE, dest="copied"), call("fetch", OLD, name=ARCHIVE, dest="tmp"),
        call("fetch", OLD, name=ARCHIVE, dest="none/x"), call("fetch", OLD, name="none", dest="made"),
        call("fetch", "1", name="none", dest="made"), sh("ln -s copied link"), call("fetch", OLD, name=MANIFEST, dest="link"))
    size = (RELEASES / OLD / MANIFEST).stat().st_size
    run("read", *(call("read", OLD, name=MANIFEST, cap=cap) for cap in (size, size - 1, 0)),
        call("read", OLD, name=MANIFEST, cap=size, seconds=0), call("read", OLD, name=MANIFEST, cap=0, seconds=0),
        call("read", OLD, name="none", cap=1), call("read", "..", name="none", cap=1),
        sh(f": > source/{OLD}/empty"), call("read", OLD, name="empty", cap=0, seconds=0))
    run("identity", call("identity"), call("identity", source="a/../b//c/."), call("identity", source="/x/../../y"),
        call("identity", source="//x"), call("identity", source=None), call("identity", source=TEMPLATE),
        call("identity", source="https://github.com/RodrigoFAbreu/workflow/releases/download/v{version}/"),
        call("identity", source="https://github.com/RodrigoFAbreu/workflow/releases/download/v{version}"),
        paths="stdout", releases=())


def roots():
    resolve = [call("resolve", OLD), call("resolve", OLD, read_only=True)]
    lock = f"cache/{OLD}.lock"
    run("root-file", *resolve, files={"cache": "x"})
    run("root-below-file", *resolve, files={"f": "x"}, root="f/a/b")
    run("root-made", call("resolve", OLD), root=".//a/b/../c/")
    run("root-link", *resolve, files={"cache": {"symlink": "elsewhere"}, "elsewhere/x": ""})
    run("root-dangling", *resolve, files={"cache": {"symlink": "elsewhere"}})
    run("root-closed", *resolve, files={"cache/x": ""}, closed=True)
    FOUND["m3-root-closed"][0]["args"][1][0:0] = [sh("chmod 555 cache")]
    run("root-closed-with-lock", sh("chmod 555 cache"), *resolve, files={lock: ""}, closed=True, random="stdout")
    run("root-closed-hit", call("ensure", OLD), sh("chmod 555 cache"), *LOOK, *resolve, closed=True)
    run("lock-directory", *resolve, files={f"{lock}/x": ""})
    run("lock-link", *resolve, files={lock: {"symlink": "../victim"}, "victim": "kept"})
    run("lock-dangling", *reversed(resolve), files={lock: {"symlink": "../victim"}, "cache/x": ""})
    run("lock-loop", *resolve, files={lock: {"symlink": f"{OLD}.lock"}})
    run("lock-content", *resolve, files={lock: "kept"})
    run("lock-closed", sh(f"chmod 444 {lock}"), *resolve, files={lock: ""}, closed=True)
    wait = (f"mkdir -p cache; flock {lock} sh -c 'touch held; sleep 1; touch released' > /dev/null 2>&1 & "
            "while [ ! -e held ]; do sleep 0.05; done")
    for name in ("resolve", "ensure"):
        run(f"lock-waits-{name}", sh(wait), call(name, OLD), releases=(OLD, NEW))
    run("lock-waits-read-only", sh(wait), call("resolve", OLD, read_only=True))
    run("lock-of-another", sh(wait), call("resolve", NEW), sh("while [ ! -e released ]; do sleep 0.05; done"), releases=(OLD, NEW))
    held = f"if flock -n {lock} true; then echo free; else echo held; fi > lock-state"
    for label, read_only in (("held", False), ("held-read-only", True)):
        run(f"lock-{label}", call("resolve", OLD, read_only=read_only, after_copy=held), sh(f"flock -n {lock} echo free"))
    run("lock-held-ensure", call("ensure", OLD, at_admit=f'{held}; staged=$({LISTING}); echo "$staged" > staged'),
        sh(f"flock -n {lock} echo free"))
    stuck = f"chmod 555 {ENTRY}; rm -f {ENTRY}/complete"
    run("discard-closed", call("ensure", OLD), sh(f"rm {ENTRY}/complete; {stuck}"), *resolve, closed=True)
    run("discard-closed-ensure", call("ensure", OLD), sh(f"rm {ENTRY}/complete; {stuck}"), call("ensure", OLD), closed=True)
    copied = {"after_copy": "echo x >> copied"}
    run("ensure-copies-nothing", call("ensure", OLD, **copied), call("ensure", OLD, **copied), call("resolve", OLD, **copied))
    run("discard-closed-root", call("ensure", OLD), sh(f"rm -r {ENTRY}; ln -s none {ENTRY}; chmod 555 cache"), *resolve, closed=True)
    # One folder per level: which of several goes first depends on the file system.
    chain = f"rm -r {ENTRY}/complete {TREE}/fixtures {TREE}/templates {TREE}/payload/.claude {TREE}/payload/scripts"
    run("discard-closed-below", call("ensure", OLD), sh(f"{chain}; chmod 555 {TREE}/payload"), *resolve, closed=True)
    run("rename-fails", call("resolve", OLD, needs=None), sh(f"rm -r {ENTRY}; mkdir {ENTRY}; chmod 0 {ENTRY}"), *resolve, closed=True)
    run("parent-missing", call("resolve", OLD, parent="none"), random="stdout")
    run("parent-file", call("resolve", OLD, parent="pins.json"), random="stdout")


def snapshots():
    once = 'if [ ! -e seen ]; then touch seen; {}; fi'
    changes = {"snapshot-manifest": 'echo >> "$1/manifest.json"', "snapshot-file": 'echo >> "$1/payload/scripts/parity-tool.sh"',
               "snapshot-added": 'touch "$1/added"', "snapshot-not-json": ': > "$1/manifest.json"', "snapshot-gone": 'rm -r "$1"',
               "snapshot-mode": 'chmod 644 "$1/payload/scripts/parity-tool.sh"'}
    for label, command in changes.items():
        random = {"random": "stdout", "paths": "stdout"} if label == "snapshot-gone" else {}
        run(f"{label}-once", call("resolve", OLD, after_copy=once.format(command)), **random)
        run(f"{label}-twice", call("resolve", OLD, after_copy=command), **random)
    run("snapshot-discovered-once", call("resolve", OLD, after_copy=once.format(changes["snapshot-file"])), pinned=False)
    run("snapshot-discovered-twice", call("resolve", OLD, after_copy=changes["snapshot-file"]), pinned=False, paths="")
    run("snapshot-then-offline", call("resolve", OLD, after_copy=changes["snapshot-file"] + "; rm -r source"))
    run("snapshot-refused-again", call("ensure", OLD), call("resolve", OLD, needs="99.0.0", after_copy=changes["snapshot-file"]))
    # Without a parent, in the temporary directory that is usable.
    run("snapshot-two", call("resolve", OLD), call("resolve", NEW), releases=(OLD, NEW))


def versions():
    bad = ("../escaped", "2.12", "v90.1.0", "", "a/b", f"{OLD}/../{OLD}", f"{OLD}\n", "090.1.0", "\u0669.1.0", None, 123, True,
           {"__float__": "1.5"}, ["1.2.3"], {"a": 1})
    files = {"escaped/SHA256SUMS": "0" * 64 + "  workflow-../escaped.tar.gz\n"}
    for name in ("resolve", "ensure", "cached", "cached_manifest"):
        run(f"version-{name}", *(call(name) | {"version": version} for version in bad), pinned=False, files=files, paths="")
    run("version-inspect", *(call("inspect") | {"version": version} for version in bad[:9]), pinned=False, files=files, paths="")
    run("version-unpinned", *(call(name, "1.2.3") for name in ("resolve", "ensure", "cached", "cached_manifest")))
    run("version-unpinned-none", call("resolve", "1.2.3"), pinned=False, discover=False, paths="")


# ------------------------------------------------------------------ choosing

def release_files(version, manifest=None, sums=None, folder="source"):
    """A release that can be inspected, though its archive holds nothing."""
    manifest = json.dumps({"workflow_version": version}) if manifest is None else manifest
    names = f"workflow-{version}.tar.gz", f"workflow-{version}.manifest.json"
    text = f"{'a' * 64}  {names[0]}\n{sha256(as_bytes(manifest))}  {names[1]}\n"
    return {f"{folder}/{version}/SHA256SUMS": text if sums is None else sums, f"{folder}/{version}/{names[0]}": "",
            f"{folder}/{version}/{names[1]}": manifest}


def choosing():
    documents = {"good": None, "not-json": "{", "empty": "", "list": "[]", "text": '"x"', "null": "null", "no-version": "{}",
                 "other": '{"workflow_version": "9.9.9"}', "number": '{"workflow_version": 1}', "not-utf-8": b'{"\xff": 1}',
                 "long-integer": '{"workflow_version": ' + "9" * 4301 + "}"}
    for label, manifest in documents.items():
        run(f"inspect-{label}", call("inspect", "1.0.0"), call("choose"), files=release_files("1.0.0", manifest), releases=(),
            pinned=False, paths="")
    for label, manifest, defect in (("lone-surrogate", '{"workflow_version": "1.0.0", "x": "\\ud800"}', "DIV-LONE-SURROGATE"),
                                    ("deep", '{"workflow_version": "1.0.0", "x": ' + "[" * 1001 + "]" * 1001 + "}", "DIV-NESTING")):
        run(f"inspect-{label}", call("inspect", "1.0.0"), call("choose"), files=release_files("1.0.0", manifest), releases=(),
            pinned=False, paths="", defect=defect)
    run("inspect-changed", sh(f"echo >> source/{OLD}/{MANIFEST}"), call("inspect", OLD), pinned=False, paths="")
    run("inspect-expired", call("inspect", OLD, seconds=0), pinned=False, paths="")
    run("inspect-sums", call("inspect", "1.0.0"), call("choose"), files=release_files("1.0.0", sums="x"), releases=(), pinned=False, paths="")

    several = {}
    for version in ("1.0.0", "1.9.0", "1.10.0", "2.0.0"):
        several |= release_files(version)
    odd = {"source/3.0.0": "file", **release_files("01.0.0"), "source/4.0.0/SHA256SUMS": "", "source/x/y": "",
           **release_files("5.0.0", folder="elsewhere"), "source/5.0.0": {"symlink": "../elsewhere/5.0.0"}}
    run("directory-listing", call("listing"), call("listing", source="none"), call("listing", source="pins.json"),
        call("listing", source=TEMPLATE), files=several | odd, releases=(), pinned=False, paths="")
    run("directory-listing-closed", sh("chmod 0 source"), call("listing"), call("choose"), files=several, pinned=False, paths="", closed=True)

    run("choose", call("choose"), call("choose", floor="1.9.0"), call("choose", floor="1.9.5"), call("choose", floor="9.0.0"),
        call("choose", take=1), call("choose", take=0), call("choose", local=["1.5.0", "1.10.0", "3.0.0-dev"]), call("choose", discover=False),
        call("choose", discover=False, local=["1.0.0"], floor="0.1.0"), call("choose", source=None), files=several, releases=(), pinned=False, paths="")
    run("choose-pinned", call("choose"), call("choose", discover=True), call("choose", discover=True, floor=NEW),
        call("choose", discover=True, source="none", floor=NEW), call("choose", discover=True, source="none", floor="91.0.0"),
        call("choose", floor="91.0.0"), files=several)
    run("choose-cached", call("ensure", OLD), sh("rm -r source"), call("choose"), call("choose", floor=OLD), call("choose", floor=NEW),
        call("choose", discover=False), call("choose", source="other"), pinned=False, paths="")
    broken = release_files("1.9.0", sums="x") | release_files("1.10.0", "{}") | {"source/2.0.0/workflow-2.0.0.manifest.json": "{ }"}
    run("choose-broken", call("choose"), files=several | broken, releases=(), pinned=False, paths="")
    run("choose-number-of-local", call("choose", local=["1.\u00b2"]), releases=(), pinned=False, paths="")
    run("choose-number-of-floor", call("choose", floor="1.\u00b2"), files=several, releases=(), pinned=False, paths="")

    def entry(version, **changes):
        names = ("SHA256SUMS", f"workflow-{version}.tar.gz", f"workflow-{version}.manifest.json")
        return {"tag_name": f"v{version}", "immutable": True, "assets": [{"name": name} for name in names]} | changes

    default = "https://github.com/RodrigoFAbreu/workflow/releases/download/v{version}/"
    served = {f"{default.replace('{version}', version)}{path.rpartition('/')[2]}": as_bytes(text).decode()
              for version in ("1.0.0", "1.9.0", "2.0.0") for path, text in release_files(version).items()}
    good = json.dumps([entry("1.0.0"), entry("1.9.0"), entry("1.1.0", assets=[]), entry("1.2.0", immutable=False), entry("2.0.0")])

    def web(label, listing, *steps, **answers):
        answers = {default.replace("{version}", name[1:].replace("_", ".")) + "SHA256SUMS": value for name, value in answers.items()}
        run(f"web-{label}", *(steps or (call("listing"), call("asked"), call("choose"), call("asked"))), source=default, releases=(),
            pinned=False, paths="", web={**served, **answers, **({} if listing is None else {GITHUB: listing})})

    web("listed", good)
    web("listed-first", good, call("choose", take=1), call("asked"))
    web("listed-floor", good, call("choose", floor="1.9.0"), call("asked"))
    web("listed-pinned-only", good, call("choose", discover=False), call("asked"))
    web("offline", None)
    web("not-a-list", "{}")
    web("expired", {"expired": "too late"})
    web("stalled", {"discovery": "stalled"})
    web("stalled-without-reason", {"discovery": ""})
    web("unhashable", json.dumps([entry("1.0.0", assets=[{"name": []}])]))
    web("candidate-offline", good, v1_9_0=None)
    web("candidate-stalled", good, v1_9_0={"discovery": "stalled"})
    web("candidate-expired", good, call("choose", local=["1.8.0"]), call("asked"), v1_9_0={"expired": "too late"})
    web("rejected-in-local", good, call("choose", local=["1.1.0"]))
    url = "https://example.invalid/1.0.0/"
    run("web-template", call("listing"), call("choose"), call("inspect", "1.0.0"), call("asked"), source=TEMPLATE, releases=(), pinned=False,
        paths="", web={url + path.rpartition("/")[2]: text for path, text in release_files("1.0.0").items()})


# ------------------------------------------------------------------ directories

def local():
    release = sh("cp -R cache/90.1.0/tree release")
    look = call("local_release", directory="release")
    alter = ("echo >> release/payload/scripts/parity_state.py; new=$(sha256sum < release/payload/scripts/parity_state.py | cut -c1-64); "
             f"old=$(sha256sum < {TREE}/payload/scripts/parity_state.py | cut -c1-64); sed -i s/$old/$new/ release/manifest.json")
    for trust, pinned in (("pinned", True), ("unpinned", False)):
        for label, command in {
                "intact": ":", "changed": "echo >> release/payload/scripts/parity-tool.sh", "altered": alter,
                "missing-file": "rm release/payload/scripts/parity-tool.sh", "added": "touch release/added",
                "mode": "chmod 644 release/payload/scripts/parity-tool.sh", "no-manifest": "rm release/manifest.json",
                "link": "mv release/payload/scripts/parity-tool.sh x; ln -s ../../../x release/payload/scripts/parity-tool.sh",
                "folder-link": "mv release/payload x; ln -s ../x release/payload",
                "directory-link": "mv release x; ln -s x release", "manifest-link": "mv release/manifest.json x; ln -s ../x release/manifest.json",
                "pipe": "rm release/payload/scripts/parity-tool.sh; mkfifo release/payload/scripts/parity-tool.sh",
                "directory-for-file": "rm release/payload/scripts/parity-tool.sh; mkdir release/payload/scripts/parity-tool.sh"}.items():
            run(f"local-{trust}-{label}", call("ensure", OLD), release, sh(command), look, pinned=pinned, paths="")
        run(f"local-{trust}-requested", call("ensure", OLD), release, look | {"version": OLD}, look | {"version": NEW},
            look | {"version": 90}, look | {"parent": "private"}, look | {"parent": "none"}, look | {"directory": ".//release/."},
            look | {"directory": "none"}, look | {"directory": "pins.json"}, pinned=pinned, paths="", random="stdout", files={"private/x": ""})
    run("local-closed", call("ensure", OLD), release, sh("chmod 0 release/payload/scripts/parity-tool.sh"), look, closed=True)

    def crafted(label, manifest, *steps, files=None, **extra):
        text = manifest if isinstance(manifest, (str, bytes)) else json.dumps(manifest)
        run(f"local-{label}", *(steps or (look,)), files={"release/manifest.json": text} | (files or {}), releases=(), pinned=False,
            **{"paths": ""} | extra)

    def document(*records, version="1.0.0", **changes):
        found = {"workflow_version": version, "upstream": {}, "artifacts": list(records), "templates": []} | changes
        return {key: value for key, value in found.items() if value is not ...}

    x = {"location": "x", "sha256": sha256(b"x")}
    for label, version in {"text": "any thing", "null": None, "number": 5, "bool": True, "list": ["1.0.0"], "object": {"a": 1}, "missing": ...}.items():
        crafted(f"version-{label}", document(version=version))
    crafted("version-number-requested", document(version=5), look | {"version": 5}, look | {"version": "5"})
    crafted("version-float", '{"workflow_version": 1.50, "upstream": 0, "artifacts": [], "templates": []}')
    crafted("version-list-requested", document(version=[1]), look | {"version": "1.0.0"})
    crafted("not-json", "{")
    crafted("not-utf-8", b"\xff")
    crafted("not-an-object", "[]")
    crafted("lone-surrogate", json.dumps(document(note="\ud800")), defect="DIV-LONE-SURROGATE")
    crafted("deep", json.dumps(document())[:-1] + ', "x": ' + "[" * 1001 + "]" * 1001 + "}", defect="DIV-NESTING")
    crafted("no-artifacts", document(artifacts=...))
    crafted("no-templates", document(templates=...))
    for number, artifacts in enumerate((None, {}, "ab", 5)):
        crafted(f"artifacts-{number}", document(artifacts=artifacts))
    crafted("artifacts-text", document(artifacts="ab", templates="c"))
    crafted("artifacts-text-empty", document(artifacts="", templates=""))
    crafted("template", document(templates=[x]), files={"release/x": "x"})
    for number, record in enumerate(({}, None, "x", [], {"sha256": "x"})):
        crafted(f"file-{number}", document(record))
    for label, location in {"null": None, "number": 5, "list": ["x"], "empty": "", "absolute": "/etc/hostname", "up": "../x", "inner-up": "a/../x",
                            "dot": "./x", "double": "a//x", "slash": "x/", "nul": "a\0b", "nul-folder": "a\0/b", "backslash": "a\\x",
                            "missing": "none", "quote": "it's/..", "long": "n" * 256}.items():
        crafted(f"location-{label}", document(x | {"location": location}), files={"release/x": "x", "release/a/x": "x", "x": "x"})
    crafted("location-manifest", document(x | {"location": "manifest.json"}))
    crafted("location-twice", document(x, x), files={"release/x": "x"})
    crafted("location-below-file", document(x, x | {"location": "x/y"}), files={"release/x": "x"}, random="stdout",
            paths="stdout")
    for number, executable in enumerate((True, 1, "no", 0, "", None, [], [0])):
        crafted(f"executable-{number}", document(x | {"executable": executable}), sh("chmod 755 release/x"), look, files={"release/x": "x"})
    crafted("no-digest", document({"location": "x"}), files={"release/x": "x"}, defect="DIV-SNAPSHOT-LEFT")


GROUPS = (values, pins, sources, parsers, entries, fetches, roots, snapshots, versions, choosing, local)


def write(folder, found):
    for name, (spec, files) in found.items():
        target = folder / name
        shutil.rmtree(target / "input", ignore_errors=True)
        target.mkdir(parents=True, exist_ok=True)
        (target / "case.json").write_text(json.dumps(spec, indent=2, ensure_ascii=False) + "\n", "utf-8")
        if files:
            parity.store_tree(target / "input", files)


def contents(folder, prefix):
    """Every generated file of the cases below `folder`: a link's target, or the bytes."""
    found = {}
    for name in sorted(path.name for path in folder.glob(f"{prefix}-*")):
        for path in [folder / name / "case.json", *(folder / name / "input").rglob("*")]:
            if path.is_symlink():
                found[path.relative_to(folder)] = path.readlink()
            elif path.is_file():
                found[path.relative_to(folder)] = path.read_bytes()
    return found


def main(prefix="m3", groups=GROUPS, cases=FOUND):
    parser = argparse.ArgumentParser(description=f"Write the {prefix}-* cases.")
    parser.add_argument("--check", action="store_true")
    options = parser.parse_args()
    for group in groups:
        group()
    if not options.check:
        write(CASES, cases)
        return 0
    with tempfile.TemporaryDirectory() as folder:
        write(Path(folder), cases)
        ours, committed = contents(Path(folder), prefix), contents(CASES, prefix)
    different = sorted({str(path) for path in ours.keys() | committed.keys() if ours.get(path) != committed.get(path)})
    print("\n".join(different) or f"{len(cases)} cases are as generated")
    return 1 if different else 0


if __name__ == "__main__":
    sys.exit(main())
