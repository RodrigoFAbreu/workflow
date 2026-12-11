#!/usr/bin/env python3
"""Write refactor B1's cases (`case.json`, and `input/` where a case reads files) into OUTDIR;
`parity.py record OUTDIR` writes `expected/`, `parity.py record-rust` the pins' `expected-rust/`.
Deterministic. No new op, wrapper or harness change: every case runs an existing shim op.

Groups:
- `refactor-b1-<site>-<file>-<value>[-divergence]`: the five sites where a reader refuses a value
  the frozen Python reads (a float, a lone surrogate as an escape or as encoded bytes, a document
  deeper than 1,000 levels), each at the function-level op where the answers differ, with the
  128-level neighbour both sides read. The pins name their `defects.toml` entry.
- `ps-read-json-from-working-tree-*`: the lone surrogate, the 1,001-level and the 128-level
  documents at `_read_json_from_working_tree`, next to the existing `-nan` pin.
- `refactor-b1-near-miss-*`: valid states, answered by the frozen Python, at the acceptance
  evaluation and its pull-request cause keys (`cause_key`, `pr_key_actionable`, `_acceptance_pr`).

`CHECKS` holds each case to the property it is for; `--check OUTDIR` asserts it over the recorded
answers.

Usage: gen_cases.py CASES OUTDIR [--check]   (CASES: the corpus the derived cases start from)"""
import copy
import json
import pathlib
import shutil
import sys

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "protocol_p5f"))
sys.dont_write_bytecode = True
import fixture as f  # noqa: E402

PREFIX = "refactor-b1-"
FLOAT, SURROGATE, NESTING = "DIV-FLOAT", "DIV-LONE-SURROGATE", "DIV-NESTING"
SHIM = ["{RUST_TARGET}/workflow-core-parity-shim"]
CONFIG = "docs/ai-workflow/WORKFLOW_CONFIG.json"
IDENTITY = ".ai-review/runtime/WORKTREE_IDENTITY.json"
SURROGATE_BYTES = b"\xed\xa0\x80"


def lists(n):
    return "[" * n + "]" * n


#: (label, the JSON literal of the key "x", the defect it is refused under, or None where both read)
VALUES = [("float", "1.5", FLOAT), ("lone-surrogate", '"\\ud800"', SURROGATE),
          ("nesting-1001-levels", lists(1000), NESTING), ("nesting-128-levels", lists(127), None)]
CASES = []   # (case, {relative path: content} for input/, expect)


def pin(label, defect):
    return label + ("-divergence" if defect else "")


def function(cid, python, rust_op, args, kwargs=None, *, repo=None, defect=None, description=""):
    case = {"id": cid, "kind": "function", "description": description,
            "function": {"python": "parity_wrappers." + python, "rust_op": rust_op, "rust_shim": SHIM},
            "args": args, "kwargs": kwargs or {}, "env": {}, "normalize": [], "cwd_tree": False}
    if repo is not None:
        case["repo"] = repo
    if defect:
        case["defect"] = defect
    return case


def add(case, files=None, expect=None):
    case["cwd_tree"] = bool(files)
    CASES.append((case, dict(files or {}), expect))


def file_content(value):
    import base64
    return {"base64": base64.b64encode(value).decode()} if isinstance(value, bytes) else value


def fixture_case(cid, python, rust_op, args_of, *, defect=None, files_of=None, kwargs=None, flow=False, **keys):
    """A case on slice P5f's fixture (`fixture.state_for`, at AWAITING_FUNCTIONAL_REVIEW): the
    state file and the policy file in the working tree, the committed registry and artifact
    declarations carrying `keys`; with `flow`, a passed functional flow at the anchor.
    `args_of(item, state, labels)` gives the arguments."""
    spec, state, labels = f.state_for("2.2", **keys)
    item = state["work_items"][f.WI]
    if flow:
        f.flow(item, labels)
    files = {f.STATE: f.dumps(state), f.POLICY: f.dumps(f.policy())}
    files.update(files_of(spec, labels) if files_of else {})
    committed = {path for commit in spec["commits"] for path in commit.get("files", {})}
    for path in sorted(committed & files.keys()):
        spec.setdefault("unstaged", {})[path] = file_content(files.pop(path))
    case = function(cid, python, rust_op, args_of(item, state, labels), kwargs, repo=spec, defect=defect)
    return case, files


# ------------------------------------------------------------------------------------------------
# Site 1: `_acceptance_reachability_blocker` (gate_reach.rs) reads the item's committed registry
# ------------------------------------------------------------------------------------------------

def gh_run():
    """`satisfy_acceptance_gate`'s canned `gh pr list` (one open pull request at HEAD, approved,
    checks green) and the resolved `gh` (`_g5f_forge`)."""
    record = f.gpt.pr_record("{{sha:HEAD}}", decision="APPROVED", reviews=f.gpt.approved("{{sha:HEAD}}"))
    return {"run": {"stdout": json.dumps([record]), "owner_stdout": '{"isInOrganization":false}\n'},
            "resolve": {"path": "/canned/gh", "sha256": "ab" * 32},
            "setup": [{"git": ["remote", "add", "origin", "https://github.com/o/r.git"]}]}


def site_reachability():
    for label, lit, defect in VALUES:
        case, files = fixture_case(PREFIX + pin("reach-registry-" + label, defect),
                                   "ps6__acceptance_reachability_blocker", "pure_state._acceptance_reachability_blocker",
                                   lambda item, state, labels: [".", f.WI, item], defect=defect, registry_key=lit)
        add(case, files, {"python": "null", "rust": None if defect else "null"})
        case, files = fixture_case(PREFIX + pin("sag-registry-" + label, defect),
                                   "g5g3_satisfy_acceptance_gate", "git.satisfy_acceptance_gate",
                                   lambda item, state, labels: [".", f.WI, f.NOW], kwargs=gh_run(), defect=defect,
                                   flow=True, registry_key=lit)
        add(case, files, {"python": "record", "rust": "AcceptancePreflightError" if defect else "record"})


# ------------------------------------------------------------------------------------------------
# Site 2: `_resolve_one_obligation` (git_transitions_5g.rs) recomputes the implementation-stage
# identity, which reads the artifact declarations
# ------------------------------------------------------------------------------------------------

OBLIGATION = "WFO-STATE-SERIALIZATION"


def site_obligation():
    def args(item, state, labels):
        return [".", item, OBLIGATION, labels["anchor"]]
    for label, lit, defect in VALUES:
        case, files = fixture_case(PREFIX + pin("obligation-declarations-" + label, defect),
                                   "g5g_resolve_one_obligation", "git.resolve_one_obligation", args,
                                   defect=defect, declarations_key=lit)
        add(case, files, {"python": "VERIFIER_UNAPPROVED",
                          "rust": "VERIFIER_UNRESOLVABLE" if defect else "VERIFIER_UNAPPROVED"})

    # the bytes form: the working-tree declarations holding an encoded surrogate
    def enc(spec, labels):
        base = {c["id"]: c for c in spec["commits"]}["base"]["files"][f.DECLARATIONS]
        return {f.DECLARATIONS: f.with_key_bytes(base, SURROGATE_BYTES)}
    case, files = fixture_case(PREFIX + "obligation-declarations-encoded-surrogate-divergence",
                               "g5g_resolve_one_obligation", "git.resolve_one_obligation", args,
                               defect=SURROGATE, files_of=enc)
    add(case, files, {"python": "VERIFIER_UNAPPROVED", "rust": "VERIFIER_UNRESOLVABLE"})


# ------------------------------------------------------------------------------------------------
# Site 3: `local_identity_observation` (claims_io.rs) reads WORKTREE_IDENTITY.json (`loads_raw`)
# ------------------------------------------------------------------------------------------------

def site_identity():
    head = ('{"repo_root": "/r", "git_common_dir": "/r/.git", "worktree_root": "/r", '
            '"generated_at": "2026-01-01T00:00:00Z", "expected_dirty_paths_by_work_item": {}')
    stdin = json.dumps({"op": "stateio.script", "args": [".", [{"do": "identity_observation"}]]})
    forms = [(label, (head + ', "x": ' + lit + "}\n").encode(), defect) for label, lit, defect in VALUES]
    forms.insert(2, ("encoded-surrogate", (head + ', "x": "').encode() + SURROGATE_BYTES + b'"}\n', SURROGATE))
    for label, raw, defect in forms:
        case = {"id": PREFIX + pin("identity-observation-" + label, defect), "kind": "cli",
                "description": "local_identity_observation over a record with one more key",
                "argv": {"python": ["{PYTHON}", "{PARITY}/cases/_sio/runner.py", "{WF}/scripts"], "rust": SHIM},
                "stdin": stdin, "env": {}, "normalize": []}
        if defect:
            case["defect"] = defect
        add(case, {IDENTITY: raw}, {"python": "valid", "rust": "undecidable" if defect else "valid"})


# ------------------------------------------------------------------------------------------------
# Site 4: `load_config` (git_transitions_5c_claims.rs, state_reader.rs): direct, and through the
# library `decide` with no work item (rows 1 and 1a read the config's default version)
# ------------------------------------------------------------------------------------------------

def config_text(lit):
    return ('{"schema_version": 1, "default_workflow_version": "2.2", "supported_versions": '
            '["1", "2.1", "2.2"], "x": %s}\n' % lit)


def site_load_config():
    repo = {"default_branch": "main", "commits": [{"id": "c0", "files": {"a": "1"}, "message": "c0\n"}]}
    state = {"schema_version": 1, "active_work_item_id": None, "work_items": {}}
    # `load_config` answers the document itself, so the frame writer's limit (more than 127
    # levels, DIV-NESTING) is reached first at 128: the neighbour both sides answer is 127 levels
    direct = VALUES[:3] + [("nesting-127-levels", lists(126), None), ("nesting-128-levels", lists(127), NESTING)]
    for label, lit, defect in direct:
        spec = copy.deepcopy(repo)
        spec["untracked"] = {CONFIG: config_text(lit)}
        add(function(PREFIX + pin("load-config-" + label, defect), "g5c_load_config", "git.load_config", ["."],
                     repo=spec, defect=defect),
            expect={"python": "2.2", "rust": "JsonError" if label == "nesting-128-levels" else
                    "1" if defect else "2.2"})
    for label, lit, defect in VALUES:
        spec = copy.deepcopy(repo)
        spec["untracked"] = {CONFIG: config_text(lit), f.STATE: f.dumps(state)}
        add(function(PREFIX + pin("decide-no-item-config-" + label, defect), "p5a_decide", "protocol.decide",
                     [".", state, None], repo=spec, defect=defect),
            expect={"python": "1", "rust": "1a" if defect else "1"})


# ------------------------------------------------------------------------------------------------
# Site 5: `_record_manual_stage_baseline` (manual_verdict.rs) classifies through the artifact
# declarations
# ------------------------------------------------------------------------------------------------

def site_manual_baseline(corpus):
    source = json.loads((corpus / "ps-record-manual-stage-baseline-impl-unicode-bundle/case.json").read_text())
    decl = "docs/ai-workflow/registry/wi-artifacts.json"
    for label, lit, defect in VALUES:
        case = copy.deepcopy(source)
        case["id"] = PREFIX + pin("manual-baseline-declarations-" + label, defect)
        files = case["repo"]["commits"][1]["files"]
        files[decl] = f.with_key(files[decl], lit)
        if defect:
            case["defect"] = defect
        add(case, None, {"python": "7", "rust": "null" if defect else "7"})


# ------------------------------------------------------------------------------------------------
# `_read_json_from_working_tree` (reconciliation.rs): the forms next to `-nan`
# ------------------------------------------------------------------------------------------------

def read_json_from_working_tree(corpus):
    source = json.loads((corpus / "ps-read-json-from-working-tree-nan/case.json").read_text())
    # the reader answers the document: the frame writer refuses more than 127 levels (DIV-NESTING),
    # so 127 is the neighbour both sides answer, and 128 the frame's own refusal
    for label, text, defect in (("lone-surrogate", '{"x": "\\ud800"}\n', SURROGATE),
                                ("nesting-1001-levels", lists(1001) + "\n", NESTING),
                                ("nesting-127-levels", lists(127) + "\n", None),
                                ("nesting-128-levels", lists(128) + "\n", NESTING)):
        case = copy.deepcopy(source)
        case["id"] = "ps-read-json-from-working-tree-" + label + ("-divergence" if label.endswith("128-levels") else "")
        case["description"] = label
        case.pop("defect", None)
        if defect:
            case["defect"] = defect
        add(case, {"data/x.json": text}, {"python": "value", "rust": "ValueError" if defect else "value"})


# ------------------------------------------------------------------------------------------------
# Near misses at the acceptance evaluation: valid states one input away from the cases that exist
# ------------------------------------------------------------------------------------------------

def labels_of(spec):
    """The commit labels of `spec`, built once (the harness's deterministic SHAs)."""
    import tempfile
    from types import SimpleNamespace
    with tempfile.TemporaryDirectory(prefix="b1-labels-") as raw:
        root = pathlib.Path(raw)
        home, cwd = root / "home", root / "repo"
        home.mkdir()
        cwd.mkdir()
        (home / "empty-gitconfig").touch()
        env = f.harness.hermetic_env(SimpleNamespace(env={}), home, {"GIT_CEILING_DIRECTORIES": raw})
        return f.harness.sha_labels(f.harness.build_repo("b1", f.harness.parse_repo("b1", spec), cwd, env))


NEAR = {"decide": ("p5a_decide", "protocol.decide"), "evaluate-gate": ("gp3_evaluate_gate", "gate_policy.evaluate_gate")}
IMPL = f.h.BUNDLE_ITEM_IMPLEMENTATION_PATH


def near_miss(name, *, stored, transform=None, adopted=None, flow_head="anchor", pr_branch=False, expect=None,
              families=tuple(NEAR)):
    """The fixture at AWAITING_FUNCTIONAL_REVIEW with a passed flow and a stored workflow_gh fact;
    `pr_branch` adds a commit on the branch `pr` (from HEAD, the implementation changed), the
    label `ahead`; `adopted` commits and adopts a policy (slice P5f's `add`). `families`: `decide`
    and `evaluate-gate` (the acceptance evaluation shows `_acceptance_pr` but not the reopen keys,
    which only `decide` reaches)."""
    spec, state, labels = f.state_for("2.2")
    if pr_branch:
        spec["commits"].append({"id": "ahead", "branch": "pr", "message": "pull-request change\n",
                                "files": {IMPL: "implementation, changed\n"}})
        spec["checkout"] = "main"
        labels = labels_of(spec)
    item = state["work_items"][f.WI]
    f.flow(item, labels, head=flow_head)
    fact = f.fact(item, labels, **stored)
    if transform:
        transform(item, fact, labels)
    if adopted is not None:
        spec["commits"].append({"id": "policy", "message": "new policy\n", "files": {f.POLICY: f.dumps(adopted)}})
        parent = state
        state = f.ws.record_gate_policy_adoption(
            state, policy=adopted, confirmation=f.gpt.confirmation_for(adopted), now=f.NOW,
            lowered=f.gp.adoption_lowering(None, None, adopted))
        spec["commits"][-1]["files"][f.STATE] = f.dumps(parent)
        spec["commits"].append({"id": "adoption", "message": "policy adoption\n\n"
                                f"{f.gp.ADOPTION_TRAILER}: {f.gp.policy_digest(adopted)}\n",
                                "files": {f.STATE: f.dumps(state)}})
        spec.setdefault("unstaged", {})[f.STATE] = f.dumps(state)
        files = {}
    else:
        files = {f.STATE: f.dumps(state)}
    for family in families:
        py, rs = NEAR[family]
        args = [".", state, f.WI] + (["acceptance"] if family == "evaluate-gate" else [])
        add(function(PREFIX + "near-miss-%s-%s" % (family, name), py, rs, args, repo=copy.deepcopy(spec),
                     description=name), files, expect and {"python": expect.get(family)})


def applied(*causes):
    def apply(item, fact, labels):
        for cause in causes:
            f.evidence(item)["pr_keys"]["applied"].append(f.gp.cause_key(cause, fact))
    return apply


def then(*steps):
    def run(item, fact, labels):
        for step in steps:
            step(item, fact, labels)
    return run


def near_misses():
    def recomputed(item, fact, labels):
        fact["identity_at_head"] = None

    def unsorted(item, fact, labels):
        fact["checks"]["failing"] = ["lint", "build"]

    def approved_at_head(item, fact, labels):
        item["technical_approval"]["reviewed_content_commit"] = labels["checklist"]

    # `cause_key`'s content_changed key holds the identity at the head: the key is applied
    near_miss("content-changed-key-applied", stored={"head": "ahead"}, pr_branch=True, families=("decide",),
              transform=then(recomputed, applied("content_changed")))
    # `cause_key` sorts the failing checks: two failing checks stored unsorted, the key applied
    near_miss("checks-failed-unsorted-key-applied", stored={"checks": "failure"}, families=("decide",),
              transform=then(unsorted, applied("checks_failed")))
    near_miss("checks-failed-unsorted", stored={"checks": "failure"}, transform=unsorted, families=("decide",))
    # `pr_key_actionable`: an adopted policy whose reopen_on leaves checks_failed out
    near_miss("reopen-on-without-checks-failed", stored={"checks": "failure"}, families=("decide",),
              adopted={"schema_version": 1, "pr_review": {"reopen_on": ["changes_requested"]}})
    # `_acceptance_pr`: a fact at the approved content whose head does not descend from the anchor
    near_miss("equal-content-not-descending", stored={}, flow_head="checklist", transform=approved_at_head)
    # `_acceptance_pr`: a fact ahead of the anchor with pending checks (its content_changed key
    # applied, so the reopen row does not answer first)
    near_miss("ahead-checks-pending", stored={"head": "ahead", "checks": "pending"}, pr_branch=True,
              transform=then(recomputed, applied("content_changed")))
    near_miss("ahead-checks-pending-needs-approval", stored={"head": "ahead"}, pr_branch=True,
              adopted={"schema_version": 1, "gates": {"acceptance": {"requires_pr_approved": True}}},
              transform=then(recomputed, applied("content_changed")))


# ------------------------------------------------------------------------------------------------
# The manual verdict ingest's feedback reader (`existing_feedback`): an existing feedback path that
# `read_text()` cannot read raises in both (a directory, a file without read permission)
# ------------------------------------------------------------------------------------------------

def feedback_reader(corpus):
    for source, short in (("git5f-ingest-existing-crlf-same-text", "git5f-ingest"),
                          ("git5g3-ing-fo-existing-crlf-same-text", "git5g3-ing-fo")):
        template = json.loads((corpus / source / "case.json").read_text())
        for label, python in (("directory", "IsADirectoryError"), ("unreadable", "PermissionError")):
            case = copy.deepcopy(template)
            case["id"] = "%s%s-existing-feedback-%s" % (PREFIX, short, label)
            case["description"] = "the existing REVIEW_FEEDBACK.md is " + ("a directory" if label == "directory"
                                                                        else "a file without read permission")
            setup = case["kwargs"]["setup"]
            n = next(i for i, step in enumerate(setup) if step.get("write", "").endswith("/REVIEW_FEEDBACK.md"))
            path = setup[n]["write"]
            setup[n:n + 1] = ([{"mkdir": path}] if label == "directory" else
                              [setup[n], {"chmod": path, "mode": "000"}])
            add(case, None, {"python": python})
    # the two-stage ingest (`git5g3-ingb-*`) reaches `_store_manual_verdict`'s read with nothing
    # earlier reading the file: a path `open()` refuses with ELOOP or ENOTDIR, a directory
    # (EISDIR), a file without read permission, and a file that starts with a UTF-8 BOM (the text
    # then differs from the verdict, so Python writes it)
    source = corpus / "git5g3-ingb-impl-feedback-same"
    template = json.loads((source / "case.json").read_text())
    inputs = {p.relative_to(source / "input").as_posix(): p.read_bytes()
              for p in sorted((source / "input").rglob("*")) if p.is_file()}
    for label, description in (
            ("self-symlink", "a symlink to itself (ELOOP)"),
            ("through-a-file", "a symlink to a path under a regular file (ENOTDIR)"),
            ("directory", "a directory (EISDIR)"),
            ("unreadable", "a file without read permission (EACCES)"),
            ("bom", "the verdict after a UTF-8 BOM")):
        case = copy.deepcopy(template)
        case["id"] = "%sgit5g3-ingb-existing-feedback-%s" % (PREFIX, label)
        case["description"] = "the existing REVIEW_FEEDBACK.md is " + description
        setup = case["kwargs"]["setup"]
        n = next(i for i, step in enumerate(setup) if step.get("write", "").endswith("/REVIEW_FEEDBACK.md"))
        step = setup[n]
        path = step["write"]
        setup[n:n + 1] = {
            "self-symlink": [{"symlink": path, "to": "REVIEW_FEEDBACK.md"}],
            "through-a-file": [{"symlink": path, "to": "../current/MANIFEST.md/x"}],
            "directory": [{"mkdir": path}],
            "unreadable": [step, {"chmod": path, "mode": "000"}],
            "bom": [{"write": path, "text": "\ufeff" + step["text"]}],
        }[label]
        add(case, inputs, {"python": label})


GROUPS = [site_reachability, site_obligation, site_identity, site_load_config, near_misses]
CORPUS_GROUPS = [site_manual_baseline, read_json_from_working_tree, feedback_reader]


def generate(corpus, out):
    for group in GROUPS:
        group()
    for group in CORPUS_GROUPS:
        group(corpus)
    ids = [case["id"] for case, _, _ in CASES]
    assert len(ids) == len(set(ids)), "duplicate ids"
    for case, files, _ in CASES:
        dest = out / case["id"]
        if dest.exists():
            shutil.rmtree(dest)
        dest.mkdir(parents=True)
        for rel, content in files.items():
            f.put(dest / "input", rel, content)
        (dest / "case.json").write_text(f.dumps(case), encoding="utf-8")
    print(len(CASES), "cases")


#: (id pattern, what Python's recorded stdout holds, what Rust's `expected-rust/` stdout holds)
CHECKS = [
    ("refactor-b1-reach-registry-", '#json\nnull', '"code":"registry_unresolvable"'),
    ("refactor-b1-sag-registry-", '{"result":{"record":', 'AcceptancePreflightError'),
    ("refactor-b1-obligation-declarations-", '"classification":"VERIFIER_UNAPPROVED"', '"classification":"VERIFIER_UNRESOLVABLE"'),
    ("refactor-b1-identity-observation-", '"state":"valid"', '"state":"undecidable"'),
    ("refactor-b1-load-config-lone-surrogate", "UnicodeEncodeError", '"default_workflow_version":"1"'),
    ("refactor-b1-load-config-nesting-128", '"default_workflow_version":"2.2"', "JsonError: the state nests deeper than 127"),
    ("refactor-b1-load-config-", '"default_workflow_version":"2.2"', '"default_workflow_version":"1"'),
    ("refactor-b1-decide-no-item-config-", '"row":"1",', '"row":"1a",'),
    ("refactor-b1-manual-baseline-declarations-", "#json\n7", "#json\nnull"),
    ("ps-read-json-from-working-tree-lone-surrogate", "UnicodeEncodeError", "ValueError: the document holds a lone"),
    ("ps-read-json-from-working-tree-nesting-1001", "#json\n[", "ValueError: the document nests deeper than 1000"),
    ("ps-read-json-from-working-tree-nesting-128", "#json\n[", "JsonError: the state nests deeper than 127"),
    ("ps-read-json-from-working-tree-nesting-127", "#json\n[", None),
    ("refactor-b1-git5f-ingest-existing-feedback-directory", '"raised":"IsADirectoryError', None),
    ("refactor-b1-git5g3-ing-fo-existing-feedback-directory", '"raised":"IsADirectoryError', None),
    ("refactor-b1-git5f-ingest-existing-feedback-unreadable", '"raised":"PermissionError', None),
    ("refactor-b1-git5g3-ing-fo-existing-feedback-unreadable", '"raised":"PermissionError', None),
    ("refactor-b1-git5g3-ingb-existing-feedback-self-symlink", '"raised":"OSError: [Errno 40]', None),
    ("refactor-b1-git5g3-ingb-existing-feedback-through-a-file", '"raised":"NotADirectoryError: [Errno 20]', None),
    ("refactor-b1-git5g3-ingb-existing-feedback-directory", '"raised":"IsADirectoryError', None),
    ("refactor-b1-git5g3-ingb-existing-feedback-unreadable", '"raised":"PermissionError', None),
    ("refactor-b1-git5g3-ingb-existing-feedback-bom", '"feedback_written":true', None),
    ("refactor-b1-near-miss-decide-checks-failed-unsorted-key", '"row":"38i"', None),
    ("refactor-b1-near-miss-decide-checks-failed-unsorted", '"row":"38d"', None),
    ("refactor-b1-near-miss-decide-", '"row":"38i"', None),
    ("refactor-b1-near-miss-evaluate-gate-", '"obtainable":[]', None),
]


def check(out):
    """Each recorded answer holds what its case is for: Python's, and a pin's Rust refusal; a
    neighbour (no `defect`) has no `expected-rust/`."""
    wrong = []
    for case, _, _ in CASES:
        cid = case["id"]
        py_has, rs_has = next((py, rs) for pattern, py, rs in CHECKS if cid.startswith(pattern))
        py = (out / cid / "expected/stdout").read_text()
        rs_path = out / cid / "expected-rust/stdout"
        if py_has not in py:
            wrong.append((cid, "python", py[:160]))
        if case.get("defect"):
            if rs_has is None or rs_has not in rs_path.read_text():
                wrong.append((cid, "rust", rs_path.read_text()[:160] if rs_path.exists() else None))
        elif rs_path.exists():
            wrong.append((cid, "rust", "an expected-rust/ without a defect"))
    assert not wrong, "\n".join(map(repr, wrong))
    print(len(CASES), "cases hold their answers")


if __name__ == "__main__":
    corpus, outdir = pathlib.Path(sys.argv[1]).resolve(), pathlib.Path(sys.argv[2])
    if "--check" in sys.argv[3:]:
        for group in GROUPS:
            group()
        for group in CORPUS_GROUPS:
            group(corpus)
        check(outdir)
    else:
        generate(corpus, outdir)
