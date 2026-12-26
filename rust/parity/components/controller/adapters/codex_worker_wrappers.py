#!/usr/bin/env python3
r"""The cases of the sandbox and of the clone of a Codex worker (`c19a-*`).

1. `run_sandbox([[NAME, ARG, ...], ...])` makes each call and lists the outcomes, as the Rust op
   `codex_worker_sandbox.run` does. The calls, the values and the outcomes are those of `codex_sandbox_wrappers.py`, for the
   module of the worker, and
       "layout"          the places of a job
       "guard_digest"    takes a name, under which the digest is kept, a worktree and the setting `workflow_metadata`
       "guard_digest_like", "check_guard"
                         take a digest, or the name of one that was kept
       "judge"           the unknown probes are given in order: the reference has none

2. `run_tree([[NAME, ARG, ...], ...])` is the same for the Rust op `codex_worker_tree.run`. NAME is "sh", or
       "constants"
       "environment"     what a program that a runner starts has, for a ceiling and the setting `no_optional_locks`
       "managed_hooks", "runtime_is_inside"
       "managed_dirty"   takes ROOT, LAYOUT
       "check_managed", "prepare"
                         take ROOT, LAYOUT, BASE and an object with their options. Of the guard of a clone only what does
                         not depend on Git is shown, and whether a second digest is the same
       "commands"        `prepare`, but the answer is each Git command, after how it runs. A last object
                         {"at": N, "stderr": TEXT} ends the Nth command that makes the clone; without a text it does not start
   In the text and the evidence of a refusal, what Git printed shows as <STDERR>, but not a text of the case, which starts with
   "kept".

3. `codex_worker_wrappers.py SCENE -- COMMAND [ARG ...]` is `codex_sandbox_wrappers.py` for these calls. SCENE has the op too.
"""
import errno
import os
import subprocess
import sys
from types import SimpleNamespace
from unittest import mock

import codex_sandbox_wrappers as tester
import functional_run_wrappers as scenes
import functional_wrappers as shared
import review_run_wrappers as runs
from codex_sandbox_wrappers import path

CONSTANTS = ("PROFILE", "LISTING_TIMEOUT", "BANNED_FLAGS", "PROBE_EXPECTED", "PROBE_INFORMATIONAL")


# ------------------------------------------------------------------ the wrapper

def layout_of(ws, value):
    return ws.WorkerLayout(path(value[0]), scenes.path(value[1]))


def sandbox_call(name, args, kept):
    from controller import codex_worker_sandbox as ws

    def digest(value):
        return kept[value] if isinstance(value, str) else value

    if name == "constants":
        out = {key: getattr(ws, key) for key in CONSTANTS}
        out["BANNED_FLAGS"] = sorted(out["BANNED_FLAGS"])
        out["LISTING_TIMEOUT"] = int(out["LISTING_TIMEOUT"])
        out["PROBE_INFORMATIONAL"] = {key: sorted(either) for key, either in ws.PROBE_INFORMATIONAL.items()}
        return out
    if name == "probe_command":
        given = dict(args[0])
        given["worktree"] = given.pop("clone")
        return ws.probe_command(tester.targets(ws, given), marker=args[1])
    if name == "judge":
        found = ws.judge(shared.raw(args[0]).decode("utf-8", "replace"))
        known = [item for item in found if not item.endswith(": not a known probe")]
        return known + sorted(set(found) - set(known))
    if name in ("check_worktree", "nested_git_entries", "check_nested"):
        return getattr(ws, name)(path(args[0]))
    if name == "guard_digest":
        key, worktree, *setting = args
        kept[key] = ws.guard_digest(path(worktree), workflow_metadata=bool(setting and setting[0]))
        return kept[key]
    if name == "guard_digest_like":
        return ws.guard_digest_like(path(args[0]), digest(args[1]))
    if name == "check_guard":
        return ws.check_guard(digest(args[0]), digest(args[1]))
    if name == "layout":
        layout = layout_of(ws, args[0])
        places = ("base", "worktree", "home", "codex_home", "last_message", "bin", "scratch", "scratch_tmp", "fake_logs")
        return {**{place: getattr(layout, place) for place in places}, "rel": layout.rel("a", "b")}
    return tester.call(name, args, ws)


def shown_prepared(ws, prepared):
    block = prepared.to_dict()
    guard = dict(prepared.guard)
    now = ws.guard_digest_like(prepared.path, prepared.guard)
    config = guard["entries"].get("config")
    # Which files a new `.git` has depends on Git.
    guard["entries"] = {"config": config and config.split(" ")[0], "same_now": prepared.guard == now}
    return {**block, "guard": guard}


def tree_call(name, args, kept):
    from controller import codex_worker_sandbox as ws, codex_worker_tree as tree

    if name == "sh":
        return scenes.shell(*args)
    if name == "constants":
        return {key: getattr(tree, key) for key in ("CAUSES", "WORKER_AUTHOR_NAME", "WORKER_AUTHOR_EMAIL")}
    if name == "environment":
        done = tree.scrubbed_runner(path(args[0]), no_optional_locks=args[1])(["/usr/bin/env"])
        return sorted(done.stdout.decode("utf-8", "replace").splitlines())
    if name == "managed_hooks":
        return tree.managed_hooks(path(args[0]), tree.scrubbed_runner(path("/"), no_optional_locks=True))
    if name == "runtime_is_inside":
        return tree.runtime_is_inside(path(args[0]), path(args[1]))
    repo, layout = SimpleNamespace(root=path(args[0])), layout_of(ws, args[1])
    if name == "managed_dirty":
        return tree.managed_dirty(repo, layout)
    base, options = args[2], (args[3:] or [{}])[0]
    if name == "check_managed":
        return tree.check_managed(repo, layout, base, **options)
    if name == "prepare":
        return shown_prepared(ws, tree.prepare(repo, layout, base, **options))
    if name == "commands":
        asked, real, fails = [], tree.scrubbed_runner, (args[4:] or [{}])[0]

        def recorded(ceiling, *, no_optional_locks=False):
            runner = real(ceiling, no_optional_locks=no_optional_locks)

            def run(argv):
                asked.append(["without locks" if no_optional_locks else "plain", *argv])
                if not no_optional_locks and sum(kind == "plain" for kind, *_ in asked) == fails.get("at"):
                    if "stderr" in fails:
                        return subprocess.CompletedProcess(argv, 3, b"", fails["stderr"].encode("utf-8"))
                    raise FileNotFoundError(errno.ENOENT, os.strerror(errno.ENOENT), "git")
                return runner(argv)
            return run

        with mock.patch.object(tree, "scrubbed_runner", recorded):
            tree.prepare(repo, layout, base, **options)
        return asked
    raise SystemExit(f"no call {name}")


def run(call, requests):
    out, kept = [], {}
    for name, *args in requests:
        try:
            answer = {"ok": call(name, args, kept)}
        except Exception as exc:
            answer = runs.failure(exc)
        out.append(scenes.clean(answer))
    return out


def run_sandbox(requests):
    return run(sandbox_call, requests)


def run_tree(requests):
    return run(tree_call, requests)


# -------------------------------------------------------------------- the scene

def without_stderr(answer):
    printed = answer.get("refused", {}).get("evidence", {}).get("stderr")
    if printed and not printed.startswith("kept"):
        answer["refused"]["evidence"]["stderr"] = "<STDERR>"
        answer["refused"]["message"] = answer["refused"]["message"].replace(printed, "<STDERR>")
    return answer


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(tester.main, sys.argv[1:], without_stderr)
