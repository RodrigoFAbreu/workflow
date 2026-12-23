#!/usr/bin/env python3
"""Write the m1-* cases: `release.py` and `installation.py`.

    gen_m1_cases.py           write every case.json and input tree
    gen_m1_cases.py --check   exit 1 when the committed ones differ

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
sys.path.insert(0, str(COMPONENT.parents[1]))
import parity  # noqa: E402

RELEASE, INSTALLATION = "workflow_manager.release.", "workflow_manager.installation."
#: rust_op: the Python side, when it is not the function of the same name.
PYTHON = {
    "release.sha256": "manager_wrappers.release_sha256",
    "release.constants": "manager_wrappers.module_constants",
    "release.version_key": RELEASE + "_version_key",
    "release.sorted_versions": "manager_wrappers.sorted_versions",
    "release.missing_items": "manager_wrappers.manager_missing_items",
    "release.parse_manifest_manager": "manager_wrappers.parse_manifest_manager",
    "release.parse_manifest_manager_hex": "manager_wrappers.parse_manifest_manager_hex",
    "release.call": "manager_wrappers.release_call",
    "installation.not_managed_text": "manager_wrappers.not_managed_text",
    "installation.installation_path": "manager_wrappers.installation_path",
    "installation.newer": "manager_wrappers.schema_error_newer",
    "installation.from_dict": INSTALLATION + "Installation.from_dict",
    "installation.read": "manager_wrappers.installation_read",
    "installation.rewritten": "manager_wrappers.installation_rewritten",
    "installation.to_dict": "manager_wrappers.installation_to_dict",
    "installation.serialize": "manager_wrappers.installation_serialize",
    "installation.all_paths": "manager_wrappers.installation_all_paths",
}
MISSING = object()
FOUND = {}


def number(text):
    return {"__float__": text}


def case(label, op, *args, files=None, chmod=None, executable=(), defect=None):
    name = f"m1-{label}"
    assert name not in FOUND, name
    spec = {
        "id": name,
        "kind": "function",
        "function": {"python": PYTHON.get(op, "workflow_manager." + op), "rust_op": op,
                     "rust_shim": ["{RUST_TARGET}/workflow-manager-parity-shim"]},
        "args": list(args),
    }
    if files:
        spec["cwd_tree"] = True
    if chmod:
        spec["chmod"] = chmod
    if defect:
        spec["defect"] = defect
    FOUND[name] = (spec, files or {}, executable)


def changed(base, **changes):
    """A copy of `base` with keys set, or removed when the value is MISSING."""
    out = {**base, **changes}
    return {key: value for key, value in out.items() if value is not MISSING}


# ------------------------------------------------------------------ versions

def versions():
    for label, text in {
            "plain": "1.13.0", "single": "7", "leading-zeros": "01.002.0", "empty": "", "text": "1.x", "trailing-dot": "1.",
            "leading-dot": ".1", "double-dot": "1..2", "newline": "1.2\n", "space": " 1", "sign": "+1",
            "underscore": "1_0", "other-digits": "\u0661.\uff12.\U0001d7d9", "superscript": "1.\u00b2",
            "quote": "it's", "null": None, "integer": 1, "bool": True, "float": number("1.5"), "nan": number("nan"),
            "list": ["1.0", None], "dict": {"a": "1"}, "digits-4300": "9" * 4300, "digits-4301": "1.0" + "9" * 4300}.items():
        case(f"version-tuple-{label}", "release.parse_version_tuple", text)
    for label, minimum, manager in (
            ("no-minimum", None, "1.0.0"), ("no-manager", "9.0.0", None), ("empty-manager", "9.0.0", ""),
            ("dev", "9.0.0", "0.0.0.dev0"), ("equal", "1.13.0", "1.13.0"), ("newer", "1.13.0", "1.14.0"),
            ("older", "1.13.0", "1.12.9"), ("numeric-order", "1.13.0", "1.9.0"), ("longer", "1.2", "1.2.0"),
            ("shorter", "1.2.0", "1.2"), ("more-digits", "9.0", "10.0"), ("bad-manager", "9.0.0", "1.0+local"),
            ("bad-both", "x", "y"), ("bad-minimum", "x", "1.0"), ("long-manager", "1", "9" * 4301),
            ("long-minimum", "9" * 4301, "1"), ("other-digits", "1.2", "\u0661.\u0663")):
        case(f"version-ok-{label}", "release.manager_version_ok", minimum, manager)
    for label, name in {"numeric": "2.3.10", "mixed": "1.0-rc_2..x", "empty": "", "superscript": "1.\u00b2",
                        "superscript-mixed": "1.a\u00b2", "other-digits": "\u0663.01", "newline": "1\n.2",
                        "digits-4301": "1." + "9" * 4301}.items():
        case(f"version-key-{label}", "release.version_key", name)
    case("version-key-order", "release.sorted_versions",
         ["2.3.10", "2.3.9", "2.3", "2.3.x", "x", "", "2.3.9-rc", "10.0", "2.3.9.0", "\U0001f600", "\uffff", "02.3.9"])
    case("constants", "release.constants")
    case("sha256", "release.sha256", "a\u00e9\n")


# ------------------------------------------------------------- manager block

DETECT = {"kind": "state-key", "key": "k"}
SIGNAL = {"name": "a-key-2", "label": "l", "detect": DETECT}
BOUNDARY = {"posture": "p", "undetectable": None, "signals": [SIGNAL]}
EXCEPTION = {"suite": "s", "test": "t", "reason": "r"}
CONFORMANCE = {"suites": {"x.py": 3, "a.py": 0}, "portability_exceptions": [EXCEPTION]}
BLOCK = {"schema_version": 1, "min_manager_version": "1.0.0", "downgrade_boundary": BOUNDARY,
         "new_work_only": ["one", "two"], "gate_default_change": "", "conformance": CONFORMANCE}


def blocks():
    def block(label, /, **changes):
        case(f"block-{label}", "release.parse_manager_block", changed(BLOCK, **changes))

    def bound(label, /, **changes):
        block(f"boundary-{label}", downgrade_boundary=changed(BOUNDARY, **changes))

    def signal(label, /, **changes):
        bound(f"signal-{label}", signals=[SIGNAL, changed(SIGNAL, **changes)])

    def detect(label, /, **spec):
        signal(f"detect-{label}", detect=spec)

    def conform(label, /, **changes):
        block(f"conformance-{label}", conformance=changed(CONFORMANCE, **changes))

    def exception(label, /, **changes):
        conform(f"exception-{label}", portability_exceptions=[EXCEPTION, changed(EXCEPTION, **changes)])

    for label, raw in {"list": [], "null": None, "text": "x", "empty": {}, "minimal": {"schema_version": 1}}.items():
        case(f"block-{label}", "release.parse_manager_block", raw)
    block("full")
    for label, value in {"null": None, "text": "1", "true": True, "float": number("1.0"), "newer": 2, "zero": 0,
                         "negative": -1, "long": 10 ** 30}.items():
        block(f"schema-{label}", schema_version=value)
    for label, value in {"null": None, "text": "1.x", "empty": "", "integer": 1, "false": False,
                         "digits-4301": "9" * 4301}.items():
        block(f"minimum-{label}", min_manager_version=value)
    for label, value in {"null": None, "empty": [], "text": "text", "item": ["a", 1], "dict": {}}.items():
        block(f"new-work-{label}", new_work_only=value)
    for label, value in {"null": None, "integer": 3, "false": False}.items():
        block(f"gate-{label}", gate_default_change=value)
    # Which of several problems is found first.
    everything = {"min_manager_version": "x", "new_work_only": 1, "gate_default_change": 1, "downgrade_boundary": 1,
                  "conformance": 1}
    names = ["schema_version", *everything]
    for count in range(len(names)):
        fixed = {"schema_version": 1, **{name: MISSING for name in everything}}
        block(f"order-{count}", **{"schema_version": 2, **everything, **{name: fixed[name] for name in names[:count]}})

    for label, value in {"null": None, "text": "x"}.items():
        block(f"boundary-is-{label}", downgrade_boundary=value)
        block(f"conformance-is-{label}", conformance=value)
    bound("no-posture", posture=MISSING)
    bound("posture-null", posture=None)
    bound("undetectable", undetectable="cannot tell")
    bound("undetectable-integer", undetectable=3)
    bound("defaults", undetectable=MISSING, signals=MISSING)
    bound("signals-null", signals=None)
    bound("signals-dict", signals={})
    bound("signal-text", signals=["a"])
    for key in SIGNAL:
        signal(f"no-{key}", **{key: MISSING})
        signal(f"{key}-integer", **{key: 1})
    for label, name in {"upper": "Bad", "underscore": "a_b", "empty": "", "newline": "a\n", "double-dash": "a--b",
                        "trailing-dash": "a-", "accent": "\u00e9", "other-digit": "a\u0661", "quotes": "'\""}.items():
        signal(f"name-{label}", name=name)
    signal("order", name="Bad", label=MISSING, detect=MISSING)

    for kind, extra in {"state-key": {"key": "k", "value": [], "phases": 1}, "state-value": {"key": "k", "value": 1},
                        "item-governing": {"value": "2.2", "key": 1}, "item-phase": {"phases": ["A", "B"]},
                        "item-field": {"key": "k", "value": None}}.items():
        detect(kind, kind=kind, **extra)
        detect(f"{kind}-bare", kind=kind)
    detect("no-kind", key="k")
    for label, kind in {"unknown": "git-grep", "list": [], "dict": {"a": "x"}, "null": None, "true": True}.items():
        detect(f"kind-{label}", kind=kind, key="k")
    detect("key-empty", kind="state-value", key="")
    detect("key-integer", kind="item-field", key=1, value=[])
    for label, value in {"text": "1", "true": True, "long": -10 ** 30}.items():
        detect(f"value-{label}", kind="state-value", key="k", value=value)
    for label, value in {"float": number("1.5"), "nan": number("nan"), "list": [1], "dict": {}}.items():
        detect(f"value-{label}", kind="state-value", key="k", value=value)
    detect("value-missing", kind="item-field", key="k")
    for label, value in {"integer": 2, "null": None, "list": []}.items():
        detect(f"governing-{label}", kind="item-governing", value=value)
    for label, value in {"empty": [], "text": "A", "mixed": ["A", None]}.items():
        detect(f"phases-{label}", kind="item-phase", phases=value)

    conform("no-suites", suites=MISSING)
    conform("suites-list", suites=[])
    for label, count in {"negative": -1, "true": True, "float": number("3.0"), "text": "3", "long": 10 ** 30}.items():
        conform(f"count-{label}", suites={"ok": 1, "it's": count})
    conform("no-exceptions", portability_exceptions=MISSING)
    conform("exceptions-dict", portability_exceptions={})
    conform("empty", suites={}, portability_exceptions=[])
    exception("text")
    conform("exception-not-object", portability_exceptions=["a::b"])
    for key in EXCEPTION:
        exception(f"no-{key}", **{key: MISSING})
        exception(f"{key}-null", **{key: None})
    for key in ("requires", "defect"):
        exception(key, **{key: "x"})
        exception(f"{key}-null", **{key: None})
        exception(f"{key}-integer", **{key: 1})
    exception("order", suite=MISSING, test=1, requires=1)

    case("missing-items-all", "release.missing_items", {"schema_version": 1})
    case("missing-items-none", "release.missing_items", BLOCK)
    case("missing-items-some", "release.missing_items", {"schema_version": 1, "new_work_only": [], "conformance": CONFORMANCE})


def manifests():
    good = json.dumps({"manager": {"schema_version": 1}})
    for label, text in {
            "no-block": "{}", "null-block": '{"manager": null}', "list": "[]", "null": "null", "number": "1.5",
            "empty": "", "trailing-comma": '{"a": 1,}', "extra-data": good + " x", "digits-4301": "[" + "9" * 4301 + "]",
            "duplicate-key": '{"manager": 1, "a": NaN, "manager": {"schema_version": 1, "new_work_only": ["\\u00e9"]}}',
            "duplicate-schema": '{"manager": {"schema_version": 1, "schema_version": 2}}',
            "float-schema": '{"manager": {"schema_version": 1e0}}', "blanks": " \n" + good + "\r\n\t",
            "nan-value": '{"manager": {"schema_version": 1, "conformance": {"suites": {"a": NaN}}}}'}.items():
        case(f"manifest-{label}", "release.parse_manifest_manager", text)
    for label, data in {
            "bom": b"\xef\xbb\xbf" + good.encode(), "not-utf8": b'{"a": "\xff"}', "cut-utf8": b'"\xe2\x82',
            "bad-continuation": b'"\xc3("', "utf16": good.encode("utf-16"), "utf32-be": good.encode("utf-32-be"),
            "utf16-odd": good.encode("utf-16-le") + b"x"}.items():
        case(f"manifest-bytes-{label}", "release.parse_manifest_manager_hex", data.hex())
    case("manifest-lone-surrogate", "release.parse_manifest_manager", '{"a": "\\ud800"}', defect="DIV-LONE-SURROGATE")
    case("manifest-deep", "release.parse_manifest_manager", '{"a": ' + "[" * 1001 + "]" * 1001 + "}", defect="DIV-NESTING")


# ------------------------------------------------------------------- Release

def digest(data):
    return hashlib.sha256(data.encode("utf-8")).hexdigest()


def record(target, location, data, category="distribution", executable=False):
    return {"target_path": target, "location": location, "category": category, "sha256": digest(data),
            "size": len(data), "executable": executable}


def template(target, data):
    return {"target_path": target, "location": f"templates/{target}", "sha256": digest(data), "size": len(data),
            "note": "kept"}


CONTENT = {"payload/a.md": "a\n", "payload/run.sh": "#!/bin/sh\n", "payload/test.py": "pass\n", "fixtures/host.md": "h\n"}
TEMPLATES = {name: name + "\n" for name in (
    "docs/ACTIVE_MILESTONE.md", "docs/ai-workflow/WORKFLOW_CONFIG.json", "docs/ai-workflow/WORKFLOW_STATE.json",
    "CLAUDE.md", ".github/workflows/workflow-conformance.yml")}
NAMES = [*CONTENT, *(f"templates/{name}" for name in TEMPLATES)]
ARTIFACTS = [record("a.md", "payload/a.md", "a\n"),
             record("run.sh", "payload/run.sh", "#!/bin/sh\n", executable=True),
             record("test.py", "payload/test.py", "pass\n", "conformance"),
             record("host.md", "fixtures/host.md", "h\n", "host-evidence")]
MANIFEST = {"workflow_version": "7.0.1", "upstream": {"tag": "v7", "n": [1, 2.5]}, "artifacts": ARTIFACTS,
            "templates": [template(*item) for item in TEMPLATES.items()], "manager": {"schema_version": 1}}


def release_files(manifest=MANIFEST, files=None):
    """The tree of one release; `manifest` is a value or the file's own content."""
    found = {**CONTENT, **{f"templates/{name}": data for name, data in TEMPLATES.items()}, **(files or {})}
    if manifest is not MISSING:
        found["manifest.json"] = manifest if isinstance(manifest, (str, bytes)) else json.dumps(manifest, indent=1) + "\n"
    return {f"rel/{name}": data for name, data in found.items() if data is not MISSING}


def releases():
    def call(label, member, *args, manifest=MANIFEST, files=None, root="rel", executable=("payload/run.sh",), **more):
        case(f"release-{label}", "release.call", root, member, *args, files=release_files(manifest, files),
             executable=[f"rel/{name}" for name in executable], **more)

    def only(manifest):
        """The files a case needs when it fails, or stops, at the manifest."""
        return dict(manifest=manifest, files=dict.fromkeys(NAMES, MISSING), executable=())

    for member in ("version", "upstream", "provenance", "manifest", "manager", "artifacts", "fixture_artifacts",
                   "templates", "payload_artifacts", "release_template_artifacts", "installable", "state_templates",
                   "verify"):
        call(member.replace("_", "-"), member)
    for member in ("payload_artifacts", "release_template_artifacts", "installable"):
        for profile in ("full", "runtime"):
            call(f"{member.replace('_', '-')}-{profile}", member, profile)
    for label, profile in {"unknown": "it's", "null": None, "list": ["full"], "float": number("1.0")}.items():
        # The profile is checked before the manifest is used.
        call(f"payload-profile-{label}", "payload_artifacts", profile, **only({"workflow_version": 1, "upstream": 1}))
        call(f"template-profile-{label}", "release_template_artifacts", profile,
             **only({"workflow_version": 1, "upstream": 1}))

    call("no-manifest", "version", **only(MISSING), root="rel/./none/")
    for label, text in {"empty": "", "bad-json": '{"a" 1}', "bom": "\ufeff{}", "crlf": '{\r\n"a":\r\n x}',
                        "not-utf8": b'{"a": "\xff"}', "digits-4301": "9" * 4301, "list": "[]", "text": '"x"', "integer": "1",
                        "null": "null", "true": "true", "float": "NaN", "no-version": "{}",
                        "no-upstream": '{"workflow_version": 1}'}.items():
        call(f"manifest-{label}", "version", **only(text))
    call("manifest-lone-surrogate", "version", **only('{"a": "\\udc00"}'), defect="DIV-LONE-SURROGATE")
    call("manifest-deep", "version", **only("[" * 1001 + "]" * 1001), defect="DIV-NESTING")
    call("manifest-is-directory", "version", **only(MISSING) | {"files": {
        **only(MISSING)["files"], "manifest.json/x": "x"}})
    call("manifest-unreadable", "version", **only(MANIFEST), chmod={"rel/manifest.json": "0o000"})
    call("root-unsearchable", "version", **only(MANIFEST), chmod={"rel": "0o000"})
    call("manifest-link", "version", **only(MISSING) | {"files": {
        **only(MISSING)["files"], "manifest.json": {"symlink": "other.json"}, "other.json": json.dumps(MANIFEST)}})
    call("manifest-dangling-link", "version", **only(MISSING) | {"files": {
        **only(MISSING)["files"], "manifest.json": {"symlink": "none"}}})
    call("root-is-file", "version", **only(MANIFEST), root="rel/manifest.json")
    for label, value in {"list": [1, "x"], "nan": float("nan"), "null": None}.items():
        call(f"version-{label}", "version", **only(changed(MANIFEST, workflow_version=value)))
    call("version-duplicate", "version", **only('{"workflow_version": 1, "upstream": 2, "workflow_version": 3}'))
    for label, value in {"authored": {"origin": "authored", "x": 1}, "null": None}.items():
        call(f"provenance-{label}", "provenance", **only(changed(MANIFEST, provenance=value)))
    for label, value in {"missing": MISSING, "null": None, "bad": {"schema_version": 3}}.items():
        call(f"manager-{label}", "manager", **only(changed(MANIFEST, manager=value)))
    call("version-with-bad-manager", "version", **only(changed(MANIFEST, manager=None)))

    shapes = {"missing": MISSING, "null": None, "integer": 1, "float": 1.5, "text": "ab", "empty-text": "", "dict": {"a": 1},
              "empty-dict": {}, "items-null": [None], "items-integer": [1], "items-text": ["x"], "items-list": [[1]],
              "items-empty": [{}]}
    for label, value in shapes.items():
        call(f"artifacts-{label}", "artifacts", **only(changed(MANIFEST, artifacts=value)))
        call(f"templates-{label}", "templates", **only(changed(MANIFEST, templates=value)))
        call(f"template-artifacts-{label}", "release_template_artifacts", **only(changed(MANIFEST, templates=value)))
        call(f"state-templates-{label}", "state_templates", **only(changed(MANIFEST, templates=value)))
    for key in ARTIFACTS[0]:
        call(f"artifact-no-{key}", "artifacts", **only(changed(MANIFEST, artifacts=[
            ARTIFACTS[0], changed(ARTIFACTS[1], **{key: MISSING})])))
    call("artifact-field-types", "installable", **only(changed(MANIFEST, artifacts=[
        changed(ARTIFACTS[0], target_path=None, location=1, sha256=[], size=2.5, executable="no"),
        changed(ARTIFACTS[0], category=["distribution"]), changed(ARTIFACTS[0], category=None)])))
    call("installable-order", "installable", **only(changed(MANIFEST, artifacts=MISSING, templates=MISSING)))
    ci = MANIFEST["templates"][-1]
    for label, path in {"list": [], "dict": {}, "null": None}.items():
        listed = [changed(ci, target_path=path)]
        call(f"template-path-{label}", "release_template_artifacts", **only(changed(MANIFEST, templates=listed)))
        call(f"state-template-path-{label}", "state_templates",
             **only(changed(MANIFEST, templates=MANIFEST["templates"] + listed)))
    for key in ("target_path", "location", "sha256", "size"):
        listed = [changed(MANIFEST["templates"][0], location=MISSING), changed(ci, **{key: MISSING})]
        call(f"template-no-{key}", "release_template_artifacts", **only(changed(MANIFEST, templates=listed)))
    call("state-templates-repeated", "state_templates", **only(changed(
        MANIFEST, templates=MANIFEST["templates"] + [{"target_path": "docs/ACTIVE_MILESTONE.md", "last": True}])))
    call("state-templates-one-missing", "state_templates",
         **only(changed(MANIFEST, templates=MANIFEST["templates"][:2])))

    a = digest("a\n")
    for label, location in {"file": "payload/a.md", "dots": "payload/../payload//./a.md", "none": "payload/none", "directory": "payload",
                            "empty": "", "below-file": "payload/a.md/x", "nul": "a\0b", "long-name": "n" * 256, "null": None, "integer": 1, "list": []}.items():
        call(f"read-{label}", "read", location)
    call("read-link", "read", "payload/link", files={"payload/link": {"symlink": "a.md"}})
    call("read-link-loop", "read", "loop", files={"loop": {"symlink": "loop"}})
    call("read-unreadable", "read", "payload/a.md", chmod={"rel/payload/a.md": "0o000"})
    call("read-verified", "read_verified", "payload/a.md", a)
    for label, expected in {"other": "0" * 64, "upper": a.upper(), "short": "\u00e9'", "null": None, "integer": 1, "true": True, "float": number("0.5"),
                            "list": [a] * 13, "dict": {"a": 1}}.items():
        call(f"read-verified-{label}", "read_verified", "payload/a.md", expected)
    call("read-verified-none", "read_verified", "payload/none", None)
    call("read-verified-version", "read_verified", "payload/a.md", "x", manifest=changed(MANIFEST, workflow_version=[1.0, None, "v"]))

    call("verify-problems", "verify", executable=(), files={
        "payload/a.md": "changed\n", "fixtures/host.md": MISSING, "templates/CLAUDE.md": MISSING, "extra": "x",
        "payload/.hidden": "x", "payload/__pycache__/test.pyc": "x", "payload/link": {"symlink": "a.md"},
        "payload/folder-link": {"symlink": "../fixtures"}, "payload/dangling": {"symlink": "none"}, "Z/z": "x",
        "payload-2/b": "x", "payload/\u00e9 \U0001f600": "x", "payload/\uffff": "x", "sub/manifest.json": "x"})
    call("verify-changed-and-not-executable", "verify", executable=(), files={"payload/run.sh": "x"})
    call("verify-not-utf8-name", "verify", files={b"payload/\xff".decode("utf-8", "surrogateescape"): "x", "payload/\uffff": "x"})
    call("verify-unlisted-folder", "verify", files={"closed/x": "x"}, chmod={"rel/closed": "0o000"})
    call("verify-unreadable", "verify", chmod={"rel/payload/a.md": "0o000"})
    case("release-verify-below-pycache", "release.call", "__pycache__/rel", "verify", files={
        f"__pycache__/{name}": data for name, data in release_files(files={"extra": "x"}).items()},
        executable=["__pycache__/rel/payload/run.sh"])
    one = ARTIFACTS[0]
    for label, entry in {
            "no-location": changed(one, location=MISSING), "no-digest": changed(one, sha256=MISSING),
            "no-digest-of-missing": changed(one, sha256=MISSING, location="none"), "digest-null": changed(one, sha256=None),
            "location-list": changed(one, location=[]), "location-null": changed(one, location=None),
            "location-integer": changed(one, location=1), "location-directory": changed(one, location="payload"),
            "location-nul": changed(one, location="a\0"), "location-dots": changed(one, location="payload/../payload/a.md"),
            "not-object": "x"}.items():
        call(f"verify-{label}", "verify", manifest=changed(MANIFEST, artifacts=[entry]),
             files={name: MISSING for name in CONTENT if name != "payload/a.md"}, executable=())
    truth = {"null": None, "zero": 0, "zero-float": 0.0, "empty-text": "", "empty-list": [], "empty-dict": {}, "one": 1,
             "nan": float("nan"), "text": "false", "list": [0], "dict": {"a": 0}, "missing": MISSING}
    call("verify-executable-truth", "verify", executable=(), manifest=changed(MANIFEST, templates=[], artifacts=[
        changed(one, location=f"payload/{label}", executable=value) for label, value in truth.items()]),
        files=dict.fromkeys(NAMES, MISSING) | {
            f"payload/{label}": "a\n" for label in truth})
    kinds = {"list": [], "text": "", "dict": {}, "integer": 1, "true": True, "float": 1.5, "null": None}
    for left, right in (("list", "dict"), ("list", "null"), ("text", "text"), ("text", "list"), ("dict", "dict"),
                        ("integer", "true"), ("integer", "float"), ("float", "list"), ("null", "integer"), ("true", "text")):
        call(f"verify-{left}-plus-{right}", "verify",
             **only(changed(MANIFEST, artifacts=kinds[left], templates=kinds[right])))
    call("verify-long-plus-float", "verify", **only(changed(MANIFEST, artifacts=10 ** 400, templates=1.5)))
    call("verify-text-items", "verify", **only(changed(MANIFEST, artifacts="a", templates="b")))
    call("verify-no-artifacts", "verify", **only(changed(MANIFEST, artifacts=MISSING, templates=MISSING)))
    call("verify-no-templates", "verify", **only(changed(MANIFEST, templates=MISSING)))


# -------------------------------------------------------------- Installation

RECORD = {
    "schema_version": 1, "workflow_version": "7.0.1", "profile": "full", "upstream": {"tag": "v7"},
    "provenance": {"origin": "authored"}, "source": {"kind": "local"}, "installed_at": "2026-01-01T00:00:00Z",
    "updated_at": "2026-01-02T00:00:00Z", "managed": {"b": {"sha256": "x", "executable": False}, "a": {}},
    "generated": {"c": {"sha256": "y", "source": "template"}}, "merged": {".gitignore": {"action": "created"}}}
PACKAGE = {"kind": "package", "repository": "example/workflow", "archive": "workflow-7.0.1.tar.gz", "sha256": "0" * 64}
#: `dict()` of each, or why it refuses.
MAPS = {"null": None, "integer": 1, "true": True, "float": number("1.5"), "text": "ab", "empty-text": "", "empty-list": [],
        "pairs": [["b", 1], ["a", 2], ["b", 3]], "text-pairs": ["ab", "c\u00e9"], "dict-pairs": [{"k": 1, "v": 2}],
        "long-pair": [["a", 1], ["a", 1, 2]], "short-pair": [["a"]], "empty-pair": [[]], "text-long": ["abc"],
        "integer-item": [1], "later-null-item": [["a", 1], None], "list-key": [[[], 1]], "dict-key": [[{}, 1]]}


def installations():
    tree = "target/.workflow-manager/installation.json"

    def read(label, content, target="target", **more):
        content = json.dumps(RECORD) if content is RECORD else content
        case(f"record-read-{label}", "installation.read", target, files={tree: content}, **more)

    def both(label, value, **more):
        """The same record as a value and as a file: `read` turns some exceptions into its own."""
        case(f"record-from-{label}", "installation.from_dict", value, **more)
        read(label, json.dumps(plain(value), indent=2) + "\n", **more)

    both("full", RECORD)
    both("minimal", {"schema_version": 1, "workflow_version": None, "profile": None, "upstream": None})
    for key in RECORD:
        both(f"no-{key}", changed(RECORD, **{key: MISSING}))
        if key not in ("schema_version", "managed", "generated", "merged"):
            for label, value in {"null": None, "integer": 1, "list": [], "dict": {}, "empty": ""}.items():
                both(f"{key}-{label}", changed(RECORD, **{key: value}))
    for label, value in {"true": True, "float": number("1.0"), "null": None, "zero": 0, "newer": 2, "newer-long": 10 ** 30,
                         "negative": -10 ** 30, "false": False, "newer-float": number("2.0"), "nan": number("nan"), "text": "1", "quote": "it's",
                         "list": [1], "dict": {"a": 1}}.items():
        both(f"schema-{label}", changed(RECORD, schema_version=value))
        case(f"record-newer-{label}", "installation.newer", value)
    case("record-newer-one", "installation.newer", 1)
    for label, value in MAPS.items():
        both(f"managed-{label}", changed(RECORD, managed=value))
    both("generated-null", changed(RECORD, generated=None))
    both("merged-null", changed(RECORD, merged=None))
    both("order-schema", {"schema_version": 0, "source": 1})
    both("order-source", {"schema_version": 1, "source": 1, "workflow_version": []})
    both("order-version", {"schema_version": 1, "workflow_version": []})
    both("order-keys", {"schema_version": 1, "managed": None})
    both("order-maps", changed(RECORD, managed=[1], generated=[[]], merged=None))
    for label, value in {"list": [], "text": "x", "null": None}.items():
        both(f"is-{label}", value)

    for label, text in {"bad-json": '{"a": }', "empty": "", "bom": "\ufeff{}", "not-utf8": b'{"a":\r\n "\xe9"}',
                        "digits-4301": '{"a": ' + "9" * 4301 + "}", "crlf-error": '{\r\n"a": 1\r\n"b"}',
                        "duplicate-keys": '{"schema_version": 9, "schema_version": 1, "workflow_version": 1, "profile": 1,'
                                          ' "upstream": {"b": 1, "a": 2, "b": -0.0}}'}.items():
        read(label, text)
    read("lone-surrogate", '{"a": "\\ud800"}', defect="DIV-LONE-SURROGATE")
    read("deep", "[" * 1001 + "]" * 1001, defect="DIV-NESTING")
    for label, value, defect in (("full", changed(RECORD, extra=1), None), ("list-map", changed(RECORD, merged=["ba", "ab"]), None),
                                 ("package", changed(RECORD, source=PACKAGE), None),
                                 ("before-sources", changed(RECORD, source=MISSING, provenance=MISSING), None),
                                 ("number-key", changed(RECORD, managed=[[1, 2]]), "DIV-NONSTR-KEYS")):
        case(f"record-rewritten-{label}", "installation.rewritten", "target", files={tree: json.dumps(value)}, defect=defect)
    read("other-target", RECORD, target="target/../none//./x")
    read("target-is-file", RECORD, target=tree)
    read("unreadable", RECORD, chmod={tree: "0o000"})
    read("folder-unsearchable", RECORD, chmod={"target/.workflow-manager": "0o000"})
    read("dangling-link", {"symlink": "none"})
    case("record-read-link", "installation.read", "target", files={
        tree: {"symlink": "../other.json"}, "target/other.json": json.dumps(RECORD)})
    case("record-read-directory", "installation.read", "target/", files={tree + "/x": "x"})
    case("record-managed", "installation.is_managed", "target", files={tree: "x"})
    case("record-managed-directory", "installation.is_managed", "target", files={tree + "/x": "x"})
    case("record-managed-dangling", "installation.is_managed", "target", files={tree: {"symlink": "none"}})
    case("record-managed-not", "installation.is_managed", "target", files={"target/x": "x"})
    for label, target in {"plain": "a/b", "spelled": "./a//b/.", "empty": "", "root": "/", "two-slashes": "//a", "up": "../a"}.items():
        case(f"record-path-{label}", "installation.installation_path", target)
        case(f"record-not-managed-{label}", "installation.not_managed_text", target)

    fields = changed(RECORD, schema_version=MISSING)
    odd = {"schema_version": number("1.0"), "workflow_version": ["1"], "profile": True, "upstream": [], "source": {},
           "provenance": number("nan"), "installed_at": number("1e+16"), "updated_at": "\u00e9\u2028\x7f\x01\"\\/\n",
           "managed": {"\U0001f600": {}, "\uffff": [], "Z": {"b": 1, "a": [None, -0]}, "a": 10 ** 30, "": number("-0.0")}}
    for label, value in {"full": fields, "defaults": {}, "empty-source": {"source": {}}, "odd": odd}.items():
        case(f"record-to-dict-{label}", "installation.to_dict", value)
        case(f"record-serialize-{label}", "installation.serialize", value)
    case("record-all-paths", "installation.all_paths",
         {"managed": {"b": 1, "a": 1}, "generated": {"c": 1, "a": 1}, "merged": {"\u00e9": 1, "B": 1}})
    case("record-all-paths-none", "installation.all_paths", {})


def plain(value):
    """A case argument as the document it stands for."""
    if isinstance(value, dict):
        return float(value["__float__"]) if "__float__" in value else {k: plain(v) for k, v in value.items()}
    return [plain(item) for item in value] if isinstance(value, list) else value


def write(folder):
    for name, (spec, files, executable) in FOUND.items():
        target = folder / name
        shutil.rmtree(target / "input", ignore_errors=True)
        target.mkdir(parents=True, exist_ok=True)
        (target / "case.json").write_text(json.dumps(spec, indent=2, ensure_ascii=False) + "\n", "utf-8")
        if files:
            parity.store_tree(target / "input", files)
            for path in executable:
                (target / "input" / path).chmod(0o755)


def contents(folder):
    """Every generated file below `folder`: a link's target, or the bytes and the executable bit."""
    found = {}
    for name in sorted(path.name for path in folder.glob("m1-*")):
        for path in [folder / name / "case.json", *(folder / name / "input").rglob("*")]:
            if path.is_symlink():
                found[path.relative_to(folder)] = path.readlink()
            elif path.is_file():
                found[path.relative_to(folder)] = (path.read_bytes(), path.stat().st_mode & 0o100)
    return found


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true")
    options = parser.parse_args()
    for group in (versions, blocks, manifests, releases, installations):
        group()
    if not options.check:
        write(CASES)
        return 0
    with tempfile.TemporaryDirectory() as folder:
        write(Path(folder))
        ours, committed = contents(Path(folder)), contents(CASES)
    different = sorted({str(path) for path in ours.keys() | committed.keys() if ours.get(path) != committed.get(path)})
    print("\n".join(different) or f"{len(FOUND)} cases are as generated")
    return 1 if different else 0


if __name__ == "__main__":
    sys.exit(main())
