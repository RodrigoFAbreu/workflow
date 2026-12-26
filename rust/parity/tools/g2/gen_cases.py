#!/usr/bin/env python3
"""Build prepare-review cases from the P7 histories and targeted fixture edits."""

import json
import shlex
from pathlib import Path
import sys

PARITY = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(PARITY))
from parity import store_tree

CASES = PARITY / "cases"
STATE = "docs/ai-workflow/WORKFLOW_STATE.json"
SCOPED = ".ai-review/wi"
PLAN_UUID = {"name": "uuid-hex", "where": "stdout:re:^(pinned snapshot:|wrote:)"}


def source_case(name):
    return json.loads((CASES / name / "case.json").read_text())


def p7(name):
    fixtures = json.loads((PARITY / "tools/protocol_p7/fixtures.json").read_text())
    fixture = fixtures[name]
    return fixture["repo"], fixture["ids"]["base"]


def repo():
    return {"commits": [
        {"id": "base", "message": "base", "files": {
            ".gitignore": "/.ai-review/\n", "old.txt": "old\n", "same.txt": "same\n",
            "rename.txt": "unchanged renamed bytes\n", "fifo": "was a regular file\n",
            "directory/keep.txt": "kept\n", "script.sh": "old script\n",
        }},
        {"id": "tip", "message": "tip", "files": {
            "old.txt": None, "rename.txt": None, "renamed.txt": "unchanged renamed bytes\n",
        }},
    ]}


def spec(name, args, *, fixture=None, files=None, norm=(), env=None, chmod=None, defect=None):
    case_id = f"g2-{name}"
    prefix = ["{PYTHON}", "{PARITY}/adapters/g2/fixture.py"]
    script = "{WF}/scripts/prepare-ai-review.sh"
    case = {"id": case_id, "kind": "cli", "argv": {
        "python": [*prefix, "python", script, "-", *args],
        "rust": [*prefix, "rust", script, "{RUST_TARGET}/workflow", *args],
    }}
    if defect:
        case["defect"] = defect
    if files:
        case["cwd_tree"] = True
    if fixture is not None:
        case["repo"] = fixture
    if norm:
        case["normalize"] = list(norm)
    if env:
        case["env"] = env
    if chmod:
        case["chmod"] = chmod
    return case, files


def date(path=".ai-review/current"):
    return {"name": "utc-now", "where": f"file:{path}/CHANGED_FILES.txt:re:^generated:"}


def edit_item(fixture, **changes):
    raw = json.loads(fixture["unstaged"][STATE])
    raw["work_items"]["wi"].update(changes)
    fixture["unstaged"][STATE] = json.dumps(raw) + "\n"


def containment():
    fixture = repo()
    fixture["commits"][0]["files"].update({
        "escape": "old regular bytes\n", "index": "old regular bytes\n",
        "target-link": "old regular bytes\n", "untracked-link": "old regular bytes\n",
        "x\udcff": "old\n", "nested\n/name.txt": "old\n",
    })
    fixture["unstaged"] = {
        "x\udcff": "changed bytes\n", "script.sh": "#!/bin/sh\n",
        "same.txt": "changed\n", "nested\n/name.txt": "changed\n",
    }
    # The fixture's second commit is the last tracked version of these paths.
    # Convert them to links in fixture.py after the parity repo builder runs.
    return fixture


def pin_mkdir(case):
    # Install the shim after the repository is built, outside the snapshot.
    # It runs the real mkdir and rewrites only the text and status of its failure.
    stub = "#!/bin/sh\nif [ \"$1\" = -p ] && [ \"$2\" = .ai-review/current/files ]; then\n  \"$REAL_MKDIR\" \"$@\" 2>/dev/null && exit 0\n  echo 'mkdir: pinned fixture failure' >&2\n  exit 42\nfi\nexec \"$REAL_MKDIR\" \"$@\"\n"
    setup = ('REAL_MKDIR="$(command -v mkdir)"; export REAL_MKDIR; '
             'mkdir -p .git/parity-bin; printf %s ' + shlex.quote(stub) +
             ' > .git/parity-bin/mkdir; chmod +x .git/parity-bin/mkdir; '
             'export PATH="$PWD/.git/parity-bin:$PATH"; exec "$@"')
    for side in ("python", "rust"):
        case["argv"][side] = ["sh", "-c", setup, "sh", *case["argv"][side]]
    return case


def cases():
    yield spec("args-empty", [])
    yield spec("args-too-many", ["HEAD", "implementation", "wi", "extra"])
    yield spec("args-unknown-stage", ["HEAD", "review"])
    yield spec("args-plan-no-id", ["HEAD", "plan"])
    yield spec("args-plan-empty-id", ["HEAD", "plan", ""])
    yield spec("args-invalid-id", ["HEAD", "post-fix", "Mixed"])
    yield spec("args-invalid-id-64", ["HEAD", "post-fix", "a" * 65])
    yield spec("args-no-repo", ["HEAD", "implementation"])
    yield spec("args-bad-base", ["missing", "implementation"], fixture=repo())
    yield spec("args-unborn", ["HEAD", "implementation"], fixture={"commits": []})

    fixture = repo()
    yield spec("args-nonutf8-base-ref", ["base-\udcff", "implementation"], fixture=fixture,
               env={"PARITY_G2_RAW_BASE": "1", "PARITY_G2_FAULT": "archive"}, norm=(date(),))

    for suffix in ("", "-pathspec-env"):
        fixture, base = p7("plan-2.2")
        env = {"PARITY_G2_FAULT": "stable-archive", "PARITY_G2_STABLE_ROOT": "1"}
        if suffix:
            env["PARITY_G2_PATHSPEC_ENV"] = "1"
        case, files = spec("plan-success" + suffix, [base, "plan", "wi"], fixture=fixture,
                           norm=(PLAN_UUID, date(f"{SCOPED}/current")), env=env)
        if suffix:
            case = {"id": case["id"], "description": "a successful plan bundle with GIT_LITERAL_PATHSPECS and GIT_ICASE_PATHSPECS in the caller's environment: the script unsets them for every child, including the in-process fingerprint and generator helpers", **{k: v for k, v in case.items() if k != "id"}}
        yield case, files

    fixture, base = p7("plan-2.2")
    yield spec("plan-wrong-base", ["HEAD", "plan", "wi"], fixture=fixture)
    yield spec("plan-missing-item", [base, "plan", "other"], fixture=fixture)
    fixture, base = p7("plan-2.2")
    edit_item(fixture, plan_revision=99)
    yield spec("plan-revision-mirror", [base, "plan", "wi"], fixture=fixture)
    fixture, base = p7("plan-2.2")
    fixture["unstaged"][STATE] = "{"
    yield spec("plan-state-invalid", [base, "plan", "wi"], fixture=fixture)
    for reason in ("anchors-missing", "anchors-malformed", "anchor-id-shape", "registry-malformed", "sweep", "declaration"):
        source = source_case(f"a2b-publish-{reason}")
        yield spec(f"plan-{reason}", ["ed57fb172d80be8ff97ad8e02cb6cb640c865b2e", "plan", "wi"], fixture=source["repo"],
                   norm=(PLAN_UUID,), env={"PARITY_G2_STABLE_ROOT": "1"})

    fixture, base = p7("plan-2.2")
    fixture["deleted"] = ["docs/ai-workflow/requirements/wi-mapping.json"]
    yield spec("plan-protected-path-absent", [base, "plan", "wi"], fixture=fixture)
    fixture, base = p7("plan-2.2")
    yield spec("finalize-plan-damaged-archive", [base, "plan", "wi"], fixture=fixture,
               env={"PARITY_G2_FAULT": "finalize", "PARITY_G2_STABLE_ROOT": "1"},
               norm=(PLAN_UUID,), files={
                   f"{SCOPED}/current.staging-leftover/marker": "interrupted\n",
                   f"{SCOPED}/.pin.staging-leftover/marker": "interrupted\n",
                   f"{SCOPED}/current.old-leftover/marker": "interrupted\n",
                   f"{SCOPED}/.pin.old-leftover/marker": "interrupted\n",
               })
    fixture, base = p7("plan-2.2")
    yield spec("finalize-plan-tar-failure", [base, "plan", "wi"], fixture=fixture,
               env={"PARITY_G2_FAULT": "archive", "PARITY_G2_STABLE_ROOT": "1"}, norm=(PLAN_UUID,))
    fixture, base = p7("impl-2.2")
    edit_item(fixture, reviewed_implementation_head="stale")
    yield spec("guard-head-mismatch", [base, "implementation", "wi"], fixture=fixture)
    fixture, base = p7("impl-2.2")
    edit_item(fixture, implementation_revision=1)
    yield spec("guard-same-head-revision", [base, "post-fix", "wi"], fixture=fixture,
               env={"PARITY_G2_FAULT": "archive", "PARITY_G2_STABLE_ROOT": "1"},
               norm=(date(f"{SCOPED}/current"),))
    fixture, base = p7("impl-2.2")
    manifest = f"{SCOPED}/current/MANIFEST.md"
    revision = json.loads(fixture["unstaged"][STATE])["work_items"]["wi"]["implementation_revision"]
    fixture["untracked"][manifest] = f"reviewed_implementation_head: earlier\nimplementation_revision: {revision + 2}\n"
    yield spec("guard-old-manifest-fallback", [base, "implementation", "wi"], fixture=fixture)

    yield spec("copy-git-stat-failure", ["{{sha:base}}", "implementation"], fixture=repo(),
               env={"PARITY_G2_FAULT": "git-diff-stat"}, norm=(date(),))
    fixture = repo()
    fixture["untracked"] = {"untracked.txt": "new\n"}
    yield spec("copy-intent-failure", ["{{sha:base}}", "implementation"], fixture=fixture,
               env={"PARITY_G2_FAULT": "git-add"})
    fixture = repo()
    fixture["checkout"] = "tip"
    fixture["untracked"] = {"*.md": "literal wildcard path\n", ":x": "literal colon path\n",
                            "untracked\udcff": "non-UTF-8\n", "sub/added.txt": "nested\n"}
    fixture["unstaged"] = {"script.sh": "#!/bin/sh\n"}
    yield spec("copy-rename-detached-modes", ["{{sha:base}}", "functional-review"],
               fixture=fixture, chmod={"script.sh": "0o751"}, norm=(date(),),
               files={".ai-review/current/empty/.keep": ""},
               env={"PARITY_G2_FAULT": "archive", "PARITY_G2_SUBDIR": "sub"})

    paths = ["", ".ai-review/source/proposal", "/etc/hosts", "~user/file", "../escape",
             "docs/.git/file", "./same.txt", "directory//keep.txt", "same.txt/",
             "context-parent/keep.txt", "escape", "directory", "does-not-exist", "new.txt", "directory/keep.txt",
             "x\udcff", "ignored-without-newline"]
    fixture = containment()
    del fixture["commits"][0]["files"]["nested\n/name.txt"]
    del fixture["unstaged"]["nested\n/name.txt"]
    fixture["commits"][0]["files"]["context-parent/keep.txt"] = "previous data\n"
    fixture["untracked"] = {"new.txt": "untracked\n"}
    yield spec("copy-containment", ["{{sha:base}}", "implementation"], fixture=fixture,
               norm=(date(),), env={"PARITY_G2_FAULT": "archive",
                                    "PARITY_G2_CONTAINMENT": "1"},
               files={".ai-review/current/CONTEXT_FILES.txt": "\n".join(paths).encode("utf-8", "surrogateescape"),
                      ".ai-review/source/proposal": "excluded even when tracked\n"})

    yield spec("archive-changes-of-plan", ["{{sha:base}}", "functional-review", "wi"], fixture=repo(),
               norm=(date(".ai-review/wi/current"),),
               env={"PARITY_G2_STABLE_ROOT": "1", "PARITY_G2_FAULT": "stable-archive",
                    "PARITY_G2_MEMBER_LIST": ".ai-review/wi/review-bundle.tar.gz"},
               files={".ai-review/wi/CHANGES_SINCE_REVIEW.md": "stage: plan\n"})
    fixture = repo()
    fixture["untracked"] = {"new.txt": "untracked\n"}
    case, files = spec("copy-index-restored", ["{{sha:base}}", "implementation"], fixture=fixture,
                       norm=(date(),), env={"PARITY_G2_FAULT": "archive"})
    # The run marks new.txt in the index for its diff; index.txt shows what it leaves there.
    listed = ["sh", "-c", '"$@"; s=$?; git ls-files --stage > index.txt; exit $s', "sh"]
    case["argv"] = {side: listed + argv for side, argv in case["argv"].items()}
    yield case, files
    fixture = repo()
    fixture["commits"][0]["files"][".gitignore"] += "/private.txt\n"
    fixture["untracked"] = {"private.txt": "ignored by Git\n"}
    yield spec("copy-ignored-context", ["{{sha:base}}", "implementation"], fixture=fixture,
               norm=(date(),), env={"PARITY_G2_FAULT": "archive"},
               files={".ai-review/current/CONTEXT_FILES.txt": "private.txt\nsame.txt\n"})

    yield spec("copy-special-file", ["{{sha:base}}", "implementation"], fixture=repo(),
               norm=(date(),), env={"PARITY_G2_SPECIAL": "1"})
    fixture = containment()
    yield spec("copy-newline-parent", ["{{sha:base}}", "post-fix"], fixture=fixture,
               norm=(date(),))

    fixture, base = p7("plan-2.2")
    fixture["untracked"][f"{SCOPED}/current/REVIEW_REQUEST.md"] = "unbound\n"
    yield spec("manifest-plan-request-missing-id", [base, "plan", "wi"], fixture=fixture,
               norm=(PLAN_UUID, {"name": "uuid-hex", "where": "stderr:re:^MissingReviewContentIdStatementError:"}),
               env={"PARITY_G2_STABLE_ROOT": "1"})
    fixture = repo()
    fixture["unstaged"] = {STATE: '{"work_items":{"wi":{"implementation_revision":1.5,"reviewed_implementation_head":"stale"}}}\n'}
    yield spec("guard-float-domain", ["{{sha:base}}", "implementation", "wi"],
               fixture=fixture, defect="DIV-FLOAT")
    fixture = repo()
    fixture["unstaged"] = {STATE: '{"work_items":{}}\n'}
    yield spec("manifest-implementation-unknown-item", ["{{sha:base}}", "implementation", "wi"],
               fixture=fixture, norm=(date(f"{SCOPED}/current"),))

    fixture = repo()
    fixture = repo()
    fixture["commits"][0]["files"]["sub/f"] = "private\n"
    yield spec("copy-context-unreadable", ["HEAD", "functional-review"], fixture=fixture,
               files={".ai-review/current/CONTEXT_FILES.txt": "sub/f\n"},
               chmod={"sub/f": "0o000"}, env={"PARITY_G2_ASSUME_UNCHANGED": "1"}, norm=(date(),))
    fixture = repo()
    yield spec("copy-remove-unreadable-subtree", ["HEAD", "functional-review"], fixture=fixture,
               files={".ai-review/current/files/blocked/child": "hidden\n",
                      ".ai-review/current/files/sibling": "remove me\n"},
               chmod={".ai-review/current/files/blocked": "0o000"}, norm=(date(),))
    fixture = repo()
    fixture["untracked"] = {"untracked.txt": "new\n"}
    yield spec("signal-cleanup-divergence", ["HEAD", "functional-review"], fixture=fixture,
               env={"PARITY_G2_FAULT": "signal"}, defect="DIV-NO-SIGNAL-HANDLERS", norm=(date(),))
    case, files = spec("copy-files-dir-is-file", ["HEAD", "functional-review"], fixture=repo(),
                       files={".ai-review/current/files": "not a directory\n"})
    yield pin_mkdir(case), files
    case, files = spec("copy-root-is-file-host-mkdir", ["HEAD", "functional-review"],
                       fixture=repo(), files={".ai-review": "not a directory\n"})
    yield pin_mkdir(case), files
    fixture = repo()
    yield spec("copy-stub-is-directory", ["HEAD", "functional-review"], fixture=fixture,
               files={".ai-review/current/REVIEW_REQUEST.md/marker": ""})
    yield from output_cases()
    case, files = spec("output-flat-joined", ["HEAD", "functional-review"], fixture=repo(), norm=(date(),),
                       env={"PARITY_G2_STDOUT": "joined", "PARITY_G2_FAULT": "flat-archive"},
                       files={".ai-review/current/CONTEXT_FILES.txt": "does-not-exist\n"})
    yield {"id": case.pop("id"), "description": "stdout and stderr are one stream: the warning on a context file "
           "stands before the closing words", **case}, files
    yield from limit_cases()
    fixture, base = p7("impl-2.2")
    case, files = spec("inherited-file", [base, "implementation", "wi"], fixture=fixture,
                       env={"PARITY_G2_INHERITED_FILE": "1", **OUTPUT}, norm=(date(f"{SCOPED}/current"),))
    yield {"id": case.pop("id"), "description": "the caller has a file open: each program that the script starts "
           "gets it, those that its Python programs start do not", **case}, files
    for stage in ("plan", "implementation", "functional-review"):
        fixture, base, ids = repo(), "{{sha:base}}", []
        if stage != "functional-review":
            (fixture, base), ids = p7("plan-2.2" if stage == "plan" else "impl-2.2"), ["wi"]
        case, files = spec(f"copy-intent-too-many-{stage}", [base, stage, *ids], fixture=fixture,
                           env={"PARITY_G2_MANY_UNTRACKED": "1"})
        yield {"id": case.pop("id"), "description": "the names of the untracked files do not fit into the "
               "arguments of one program: git cannot be started, exit 126, and no file is changed", **case}, files


OUTPUT = {"PARITY_G2_STABLE_ROOT": "1"}
BORDER = ("The output is smaller than the buffer of Python and of a pipe, so {who} only when it ends: "
          "{what}")


def output_cases():
    """The output cannot be written: a full device, a closed pipe, no stdout at all."""
    def output(name, stdout, description, *, stage="functional-review", defect=None, **env):
        fixture, args, layout = repo(), ["{{sha:base}}", stage], ".ai-review"
        if stage != "functional-review":
            fixture, base = p7("plan-2.2" if stage == "plan" else "impl-2.2")
            args, layout = [base, stage, "wi"], SCOPED
        old = {f"{layout}/current/OLD_FILE.txt": "previous bundle\n",
               f"{layout}/current/files/old.txt": "previous bundle\n",
               f"{layout}/review-bundle.tar.gz": "previous archive\n"}
        if stage == "plan":
            old[f"{layout}/.pin/old.txt"] = "previous pin\n"
        env = {"PARITY_G2_STDOUT": stdout, **env}
        if stage == "functional-review":
            env.setdefault("PARITY_G2_FAULT", "flat-archive")
        else:
            env.update(OUTPUT)
        if env.get("PARITY_G2_FAULT") == "stable-archive":
            env["PARITY_G2_MEMBER_LIST"] = f"{layout}/review-bundle.tar.gz"
        norm = [] if stage == "plan" and "PARITY_G2_FAULT" not in env else [date(f"{layout}/current")]
        if stage == "plan" and stdout not in ("full", "pipe:0"):
            norm.insert(0, PLAN_UUID)
        case, files = spec("output-" + name, args, fixture=fixture, files=old, env=env, norm=norm, defect=defect)
        return {"id": case.pop("id"), "description": description, **case}, files

    whole = "nothing is published: current/, .pin/ and the archive are the previous ones, and no staging folder is left"
    yield output("plan-full", "full", BORDER.format(
        who="the program that pins the plan fails", what="exit 120 before the files of the bundle are written, and " + whole), stage="plan")
    yield output("plan-closed-pipe", "pipe:0", BORDER.format(
        who="the program that pins the plan fails", what="exit 120, and " + whole), stage="plan")
    yield output("plan-manifest-closed-pipe", "pipe:4", BORDER.format(
        who="the program that writes the manifest fails", what="exit 120 with MANIFEST.md in the staging folder, and " + whole),
        stage="plan", PARITY_G2_WAIT="git")
    yield output("plan-end-closed-pipe", "pipe:9",
                 "The reader goes away after the lines on the manifest. The next output is the closing words, after the "
                 "new bundle is in place: the bundle is replaced, and the script ends by SIGPIPE",
                 stage="plan", PARITY_G2_WAIT="tar", PARITY_G2_FAULT="stable-archive")
    placed = ("exit 120. This stage writes current/ in place, so its files are new, and the "
              "archive is the previous one")
    for stage, name, stdout in (("implementation", "full", "full"), ("post-fix", "closed-pipe", "pipe:0")):
        yield output(f"{stage}-{name}", stdout, BORDER.format(
            who="the program that writes the manifest fails", what=placed), stage=stage)
    yield output("implementation-end-closed-pipe", "pipe:5",
                 "The reader goes away after the lines on the manifest. The next output is the closing words, after the "
                 "new archive is in place: the bundle is replaced, and the script ends by SIGPIPE",
                 stage="implementation", PARITY_G2_WAIT="tar", PARITY_G2_FAULT="stable-archive")
    end = "The flat layout writes nothing before its closing words, so the bundle is already replaced: "
    yield output("flat-full", "full", end + "the first echo fails, exit 1")
    yield output("flat-closed-pipe", "pipe:0", end + "the script ends by SIGPIPE")
    yield output("flat-ignored-pipe", "ignored-pipe:0", end + "with SIGPIPE ignored by the caller, the first echo fails",
                 defect="DIV-G2-IGNORED-SIGPIPE")
    yield output("flat-closed", "closed", end + "without a stdout, the first echo fails",
                 defect="DIV-G2-CLOSED-STDOUT")


def limit_cases():
    """No file may be larger than 1024 bytes. The names of the new files leave the index again."""
    def limit(name, description, *, branch=None, **untracked):
        first = {"message": "base", "files": {".gitignore": "/.ai-review/\n", "old.txt": "old\n"}}
        if branch:
            first["branch"] = branch
        fixture = {"commits": [first], "untracked": {"new.txt": "new\n", **untracked}}
        case, files = spec("limit-" + name, ["HEAD", "functional-review"], fixture=fixture,
                           env={"PARITY_G2_FILE_LIMIT": "1024"}, norm=() if branch else (date(),))
        return {"id": case.pop("id"), "description": description, **case}, files

    yield limit("echo", "the script's own echo exceeds the limit: a signal ends the script, which says nothing, 153",
                branch="/".join(["b" * 200] * 6))
    yield limit("git", "the output of git diff exceeds the limit: Bash names git, 153",
                large="a line of the new file\n" * 60)
    yield limit("copy", "a copy of a changed file exceeds the limit: Bash names cp, 153",
                zeros={"base64": "AAAA" * 500})


def main():
    directory = Path(sys.argv[1])
    ids = []
    for case, files in cases():
        # The committed files of these three cases hold "normalize" as the last key.
        if case["id"] in {"g2-copy-context-unreadable", "g2-signal-cleanup-divergence", "g2-guard-same-head-revision"}:
            case["normalize"] = case.pop("normalize")
        folder = directory / case["id"]
        folder.mkdir(parents=True, exist_ok=True)
        if files:
            store_tree(folder / "input", files)
        (folder / "case.json").write_text(json.dumps(case, indent=2) + "\n")
        ids.append(case["id"])
    print("\n".join(sorted(ids)))


if __name__ == "__main__":
    main()
