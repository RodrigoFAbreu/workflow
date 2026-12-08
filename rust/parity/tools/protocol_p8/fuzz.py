#!/usr/bin/env python3
"""Differential fuzz of slice P8 over argv: N random argument vectors (seeded), each run by the
Python `workflow_protocol.run` in process and by the Rust `workflow-core-protocol-cli` as a
subprocess, in one working directory holding a valid state (also under `sub/`), a file, a
directory link, a file link, a dangling link and a loop, outside any repository, with the
harness's hermetic environment. Compared: the envelope line, the exit status, and for an
`internal_error` the traceback's exception class. The vocabulary is the grammar's: the operation
names and near misses, every option and prefixes of it, `=`-joined forms, `--`, `-`, `-h`, the
major values (Unicode digits, underscores, blanks, signs, big numbers) and root spellings, plus
random printable text. No argument holds a NUL (argv cannot) or a lone surrogate
(`DIV-NONUTF8-ARGV`). An input whose Rust answer is the `NotImplementedError` of an operation not
ported yet (`next-action`, `reconcile`, `record-external-result` past a successful parse and
`--repo-root` check) is counted as skipped, not compared. Prints the number of mismatches and
skips and the first few mismatches. Needs the debug binary;
run it under the D-013 memory cap and `timeout`.
Usage: fuzz.py N SEED"""
import contextlib
import io
import json
import os
import pathlib
import random
import subprocess
import sys
import tempfile

REPO = pathlib.Path(__file__).resolve().parents[4]
sys.path[:0] = [str(REPO / "scripts"), str(REPO / "rust/parity")]
sys.dont_write_bytecode = True
import workflow_protocol as p  # noqa: E402
import workflow_gate_policy as gp  # noqa: E402
import workflow_test_harness as h  # noqa: E402

BIN = REPO / "rust/target/debug/workflow-core-protocol-cli"
OPS = list(p.OPERATIONS)
OPTS = ["--repo-root", "--protocol-major", "--work-item", "--kind", "--expect-state-identity", "--decision",
        "--input", "--run-ref"]
KINDS = ["functional_checklist", "functional_review", "plan_document", "plan_review_inputs", "review_bundle",
         "review_feedback", "Plan_document", "bogus", ""]
MAJORS = ["1", "2", "0", "-1", "-0", "+1", " 1 ", "01", "1_0", "0_1", "_1", "1_", "١", "１", "¹",
          "\U0001d7cf", " 1", "x", "", "1.0", "99999999999999999999", "1" + "0" * 4300, "0" * 4299 + "1"]
ROOTS = [".", "./", "sub", "sub/", "sub//", "f", "f/", "f/..", "missing", "missing/../sub", "/", "//", "",
         "/nonexistent", "link-dir", "link-file", "dangling", "loop", "..", "~", " ", "dé"]
IDS = ["wi", "WI", "a", "", "-x", "a/b", "..", "describe", "wé", " wi"]


def rnd_text(r):
    alphabet = "abc-_=. /é١ \t\n"
    return "".join(r.choice(alphabet) for _ in range(r.randint(0, 6)))


def token(r):
    k = r.random()
    if k < 0.18:
        return r.choice(OPS + ["Describe", "verify ", "next_action", "descr", "bogus"])
    if k < 0.40:
        o = r.choice(OPTS)
        if r.random() < 0.3:
            o = o[:r.randint(2, len(o))]
        if r.random() < 0.25:
            return o + "=" + r.choice(MAJORS + ROOTS + IDS + KINDS)
        return o
    if k < 0.50:
        return r.choice(["--", "-", "-h", "--help", "-x", "--=x", "--=", "---", "-1", "-hx", "--bogus"])
    if k < 0.62:
        return r.choice(MAJORS)
    if k < 0.74:
        return r.choice(ROOTS)
    if k < 0.84:
        return r.choice(IDS)
    if k < 0.92:
        return r.choice(KINDS)
    return rnd_text(r)


def argv_of(r):
    shape = r.random()
    if shape < 0.5:  # mostly well-formed around one operation
        op = r.choice(OPS)
        pre = [r.choice(["--repo-root", "--protocol-major", "--r", "--p"]) for _ in range(r.randint(0, 2))]
        out = []
        for o in pre:
            out += [o, r.choice(ROOTS if o.startswith("--r") else MAJORS)]
        out.append(op)
        for _ in range(r.randint(0, 3)):
            o = r.choice(OPTS)
            if r.random() < 0.3:
                o = o[:r.randint(3, len(o))]
            out += [o, r.choice(IDS + KINDS + ROOTS)] if r.random() < 0.85 else [o]
        return out
    return [token(r) for _ in range(r.randint(0, 7))]


def category(stderr):
    lines = [x for x in stderr.splitlines() if x.strip()]
    if not lines:
        return None
    return lines[-1].split(":", 1)[0].rsplit(".", 1)[-1]


def main():
    n, seed = int(sys.argv[1]), int(sys.argv[2])
    r = random.Random(seed)
    tmp = pathlib.Path(tempfile.mkdtemp(prefix="fuzz-p8-"))
    home, cwd = tmp / "home", tmp / "cwd"
    home.mkdir()
    cwd.mkdir()
    (home / "empty-gitconfig").write_bytes(b"")
    good = json.dumps(h.base_state(wi=h.base_work_item(state_revision=1)), indent=2) + "\n"
    for rel in ("docs/ai-workflow/WORKFLOW_STATE.json", "sub/docs/ai-workflow/WORKFLOW_STATE.json",
                "dé/docs/ai-workflow/WORKFLOW_STATE.json"):
        (cwd / rel).parent.mkdir(parents=True, exist_ok=True)
        (cwd / rel).write_text(good)
    (cwd / "f").write_text("x\n")
    for name, target in (("link-dir", "sub"), ("link-file", "f"), ("dangling", "nowhere"), ("loop", "loop")):
        os.symlink(target, cwd / name)
    env = {"PATH": os.environ["PATH"], "HOME": str(home), "LANG": "C.UTF-8", "LC_ALL": "C.UTF-8", "TZ": "UTC",
           "PYTHONHASHSEED": "0", "PYTHONDONTWRITEBYTECODE": "1", "GIT_CONFIG_NOSYSTEM": "1",
           "GIT_CONFIG_GLOBAL": str(home / "empty-gitconfig"), "GIT_TERMINAL_PROMPT": "0",
           "GIT_CEILING_DIRECTORIES": str(tmp)}
    os.environ.clear()
    os.environ.update(env)
    os.chdir(cwd)
    bad = []
    skipped = 0
    for i in range(n):
        argv = argv_of(r)
        gp.clear_caches()
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            body, code = p.run(list(argv))
        want = json.dumps(body, sort_keys=True, ensure_ascii=False) + "\n"
        got = subprocess.run([str(BIN), *argv], capture_output=True, env=env, cwd=cwd)
        if b"is not ported (step 6, slice" in got.stdout:
            skipped += 1
            continue
        same = (got.stdout.decode("utf-8", "replace") == want and got.returncode == code
                and category(got.stderr.decode("utf-8", "replace")) == category(err.getvalue()))
        if not same:
            bad.append((argv, want[:300], got.stdout[:300], code, got.returncode))
    print("%d inputs, %d mismatches, %d skipped (operation not ported)" % (n, len(bad), skipped))
    for b in bad[:5]:
        print(b)
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
