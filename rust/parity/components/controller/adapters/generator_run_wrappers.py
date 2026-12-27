#!/usr/bin/env python3
r"""The cases of the guarded run of the bundle generator (`c20c-generator-*`).

1. `run([[NAME, ARG, ...], ...])` makes each call and lists the outcomes, as the Rust op `generator_run.run` does. NAME is
   one of
       "constants"
       "sh"       a script with /bin/sh in the scene; its output is the answer
       "landing"  ROOT, BASE, HEAD: revisions of the repository, or null for the head
       "tree"     ROOT
       "copies"   ROOT, STAGE, BASE, WORK ITEM
       "run"      an object: "root", "stage", "base", "work_item", "landed" ([BASE, HEAD] or null), "timeout" (null: the
                  default), "tag", "ctrl_c" (as there), and "progress", a STEP of `codex_review_role_wrappers.py` by the name that the callback
                  gets. The answer has how it ended and those names

2. `generator_run_wrappers.py SCENE SCRIPTS -- COMMAND [ARG ...]` runs COMMAND in the scene as
   `codex_review_role_wrappers.py` does.
"""
import dataclasses
import sys

import codex_review_role_wrappers as roles
import functional_run_wrappers as scenes
import review_launch_wrappers as launches

path = roles.path


def commit(root, revision):
    return None if revision is None else scenes.shell(f"git -C '{root}' rev-parse --verify '{revision}'").strip()


def guarded_run(given):
    from controller import generator_run

    root, events = given["root"], []

    def on_progress(name):
        events.append(name)
        roles.scripted((given.get("progress") or {}).get(name))

    landed = given.get("landed")
    options = {} if given.get("timeout") is None else {"timeout": given["timeout"]}
    if landed is not None:
        options.update(carry_base=commit(root, landed[0]), landed_head=commit(root, landed[1]))
    try:
        ended = {"ok": dataclasses.asdict(generator_run.run(
            path(root), stage=given["stage"], base_commit=commit(root, given["base"]), work_item_id=given["work_item"],
            progress=on_progress, ownership_tag=given.get("tag"), **options))}
    except (Exception, KeyboardInterrupt) as exc:
        ended = launches.failure(exc)
    return {"ended": ended, "events": events}


def call(name, args):
    from controller import generator_run as generator

    if name == "sh":
        return scenes.shell(*args)
    if name == "constants":
        return {key: getattr(generator, key) for key in ("CAUSES", "STAGES", "TIMEOUT_SECONDS", "TAIL_BYTES")}
    if name == "landing":
        root, base, head = args
        return generator.check_landing(path(root), commit(root, base), commit(root, head))
    if name == "tree":
        return generator.check_tree(path(args[0]))
    if name == "copies":
        root, stage, base, work_item = args
        return generator.check_copy_sources(path(root), stage, commit(root, base), work_item)
    if name == "run":
        return guarded_run(*args)
    raise SystemExit(f"no call {name}")


def run(requests):
    out = []
    for name, *args in requests:
        try:
            answer = {"ok": call(name, args)}
        except (Exception, KeyboardInterrupt) as exc:
            answer = launches.failure(exc)
        out.append(scenes.clean(answer))
    return out


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(roles.main, sys.argv[1:], "generator_run.run")
