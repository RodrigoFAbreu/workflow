#!/usr/bin/env python3
"""The loop between a pull request and the acceptance of a milestone (`c24g-pr-*`).

    pr_loop_wrappers.py SCENE --explain N PROGRAM [ARG ...] -- COMMAND [ARG ...]

It is `job_step_wrappers.py`, whose docstring has the fields of SCENE. COMMAND is one side of its op, which does the whole
steps of one run in one process. The target has the scripts of Workflow 2.29.22, which decide and judge, at the gate of the
acceptance, and `gh` of PATH answers with a pull request that the scene changes. A run has also

    acceptance   the policy of the acceptance that the target adopts; null for the policy of the Workflow
    bound        false: the Controller has no record of a pull request
    world        what the pull request is like at the start

and its calls ["sh", SCRIPT] have in `$root`

    effect NAME [ARG ...]   what a person does: `pr_loop_effects.py`
    explain                 the lines of `explain` of the same side on what comes next. PROGRAM with its ARGs, N words, is that
                            command line, with "PYTHONPATH=..." before it where it needs that

A whole command cannot do these steps: it takes no `gh` from a temporary folder for this report, and every case runs in one.
The op takes it ("any_gh"), as Python's own tests put an object in the place of `gh`.
"""
import json
import os
import re
import shlex
import shutil
import sys
from pathlib import Path

import contract_wrappers as base
import job_external_wrappers as external
import job_plan_wrappers as plans
import job_step_wrappers as steps

EFFECTS = Path(__file__).resolve().parent / "pr_loop_effects.py"
#: `effect` has the PATH of the case, also when a side starts it with another.
EFFECT = """#!/bin/sh
export PATH={path}
cd "${{0%/*}}/repo" && exec {python} -B -E -s ../pr_loop_effects.py "$@"
"""
GH = """#!/bin/sh
exec "${0%/*}/../effect" gh "$@"
"""
#: What `explain` says of the gate and of the next step; the rest of it is in other cases. The record
#: of the program that it keeps in the runtime root is taken away: the steps have none.
#: The Controller does not get the settings of the scene's scripts (`git_settings.NO_TIDYING`).
EXPLAIN = """#!/bin/sh
cd "${{0%/*}}" && env -u GIT_CONFIG_COUNT HOME="$PWD/home" PATH={path} {program} --runtime-dir "$PWD/rt" --workflow-manager "$PWD/bin/workflow-manager" \\
    "$@" explain "$PWD/repo" > explained 2>&1 || {{ cat explained; echo "exit $?"; exit 0; }}
rm -f rt/identity.json
{python} -B -E -s - "$@" <<'END'
import json, sys
text = open("explained", encoding="utf-8").read()
if sys.argv[1:] == ["--json"]:
    print("pr_report", json.dumps(json.loads(text).get("pr_report")))
else:
    starts = ("next automatic action", "pull request report", "human gate", "gate", "what is required", "reason")
    print(*(line for line in text.splitlines() if line.strip().startswith(starts)), sep="\\n")
END
"""


class Scene(steps.Scene):
    explain = ()
    #: A run has up to eleven steps, and a real Workflow that is asked several times in each.
    limit = 600

    def programs(self):
        super().programs()
        root, path = self.root, os.environ["PATH"]
        shutil.copy(EFFECTS, root)
        own = {"python": shlex.quote(sys.executable), "path": shlex.quote(path)}
        program = " ".join(shlex.quote(word) for word in self.explain)
        for name, text in {"effect": EFFECT.format(**own), "tools/gh": GH, "bin/workflow-manager": "#!/bin/sh\nexit 0\n",
                           "explain": EXPLAIN.format(program=program, **own)}.items():
            steps.shared.act(root, {"write": name, "text": text, "mode": "755"})
        (root / "home").mkdir()
        world = json.dumps({"checks": "pending", "decision": "", **self.run.get("world", {})})
        ready = shlex.quote(json.dumps(self.run["acceptance"])) if self.run.get("acceptance") else ""
        external.shell(root, f"./effect world {shlex.quote(world)} && ./effect ready {ready}")
        if self.run.get("bound", True):
            external.shell(root, "./effect bind")
        self.settle("2.29.22")

    def masked(self, text):
        # The Workflow writes the time of the day into what it was told of the pull request, and its state has a digest.
        text = re.sub(r'("(?:state_identity|envelope_digest|fact_id)": )"[^"]*"', r'\1"<OF THE STATE>"', super().masked(text))
        text = re.sub(r'(WORKFLOW_STATE\.json": \{"comparable": true, "digest": )"[^"]*"', r'\1"<OF THE STATE>"', text)
        text = re.sub(r"^( *(?:state_identity|envelope_digest): ).*", r"\1<OF THE STATE>", text)
        return re.sub(r"(?<=<ROOT>/rt/repositories/)[0-9a-f]{64}", "<KEY>", text)


def main(argv):
    if len(argv) < 6 or argv[1] != "--explain":
        raise SystemExit(__doc__)
    count = int(argv[2])
    Scene.explain, steps.Scene = argv[3:3 + count], Scene
    return steps.main([argv[0], *argv[3 + count:]])


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(main, sys.argv[1:])
