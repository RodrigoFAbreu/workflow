#!/usr/bin/env python3
"""Write the c24b1-* cases: whole steps of a job that the route gives to Codex, for the tests of the Python Controller
about what such a job may change, when its result is refused and what is generated again.

    gen_c24b1_cases.py           write every case
    gen_c24b1_cases.py --check   exit 1 when the committed ones differ

It never touches expected/: record a new case with `parity.py record`. The scenes are those of
`adapters/job_step_wrappers.py`; `rust/coverage/controller/verdicts/c24b1.toml` names the tests that each run stands for.
"""
import argparse
import json
import sys
from pathlib import Path

COMPONENT = Path(__file__).resolve().parent.parent
CASES = COMPONENT / "cases"
#: {case: {relative path: text}}
FOUND = {}

COMMAND = "---\ndescription: do it\nargument-hint: \"<item>\"\nstate_writer: true\n---\nDo it: $ARGUMENTS\n"
WORKFLOW = {f".claude/commands/{name}.md": COMMAND for name in (
    "apply-plan-review", "apply-implementation-review", "milestone-implement")}
#: kind of the carried repository: (what the Workflow asks for, the role of the route)
KINDS = {"plan": ("apply-plan", "apply-plan-review"), "impl": ("apply-implementation", "apply-implementation-review"),
         "self": ("self-review", "milestone-implement-self-review")}
#: What is in the managed repository afterwards: commits, refs, index, every file of the item, of the Workflow and of its
#: scripts with mode and digest, hooks, and what is left of the worker's folder.
LOOK = r"""cd repo
echo "on $(git symbolic-ref HEAD): $(git log --format=%s | tr '\n' '|')"
git for-each-ref --format='ref %(refname) %(objectname)'
echo "index $(git ls-files -s | git hash-object --stdin)"
git status --porcelain=v1 --untracked-files=all --ignored | LC_ALL=C sort
find .ai-review docs scripts .workflow-manager src.txt .gitignore -not -type d 2>/dev/null | LC_ALL=C sort | while read -r one; do
  if [ -L "$one" ]; then echo "link $one -> $(readlink "$one")"
  elif [ -f "$one" ]; then echo "$(stat -c %a "$one") $one $(git hash-object "$one" | cut -c1-12)"
  else echo "special $one"; fi; done
echo "hooks: $(ls .git/hooks 2>/dev/null | tr '\n' ' ')"
cd ..
for one in rt/worker/*; do [ -e "$one" ] || continue; echo "worker: $(ls -A "$one" | tr '\n' ' ')"
  [ ! -d "$one/codex-home" ] || echo "home: $(ls -A "$one/codex-home" | tr '\n' ' ')"; done
for one in outside.txt marker ran; do [ ! -e "$one" ] || echo "$one: $(cat "$one")"; done
[ ! -e outside.txt ] || [ ! repo/src.txt -ef outside.txt ] || echo "outside.txt is src.txt"
for one in $(find repo/.ai-review repo/docs -type f); do [ ! "$one" -ef repo/src.txt ] || echo "$one is src.txt"; done
true
"""
#: The Workflow's answer when a plan was revised and its bundle is the old one.
STALE = {"result": {"class": "invalid", "to": {"phase": "AWAITING_LOCAL_PLAN_REVIEW", "state_identity": "sha256:bb"},
                    "invalid_reasons": [{"code": "plan_review_not_bound", "text":
                                         "AWAITING_LOCAL_PLAN_REVIEW with plan_review_publication_status BUNDLE_UNVERIFIED"}]}}
SAY = 'echo done > "$say"\n'
KEY = "-----BEGIN OPENSSH PRIVATE KEY-----"


def text_of(value):
    return json.dumps(value, indent=1, ensure_ascii=False) + "\n"


#: Slow cases: each gets a limit of its own (`../test_limits.py`).
LIMITED = frozenset((
    "generation-torn-impl", "generator-guard", "generator-plants", "impl-ends", "plan-ends", "plan-refused",
    "real-impl", "real-plan", "review-ends-implementation", "review-ends-plan", "review-gate",
))


def case(label, note, runs, common=None, adapter="job_step_wrappers"):
    name = f"c24b1-{label}"
    assert name not in FOUND, name
    notes = [run["note"] for run in runs]
    assert len(set(notes)) == len(notes), sorted(note for note in notes if notes.count(note) > 1)
    wrapper = ["{PYTHON}", f"{{COMPONENT}}/adapters/{adapter}.py", "scene.json", "--"]
    python = ["{PYTHON}", "{COMPONENT}/adapters/py_call.py", "--path", "{ORACLE}", "--path", "{COMPONENT}/adapters",
              f"{adapter}.run"]
    spec = {"id": name, "kind": "cli", "note": note, "cwd_tree": True,
            "argv": {"python": [*wrapper, *python], "rust": [*wrapper, "{RUST_TARGET}/workflow-controller-parity-shim"]}}
    if label in LIMITED:
        spec["timeout"] = 300
    FOUND[name] = {"case.json": text_of(spec), "input/scene.json": text_of({"common": common or {}, "runs": runs})}


#: The Workflow's answer when a self-review ended.
HANDED = {"result": {"class": "progress", "to": {"phase": "AWAITING_LOCAL_IMPLEMENTATION_REVIEW",
                                                 "state_identity": "sha256:bb"}}}


def run(note, kind, codex, **more):
    """One step of a job of the kind, whose worker runs `codex` in its clone."""
    asks, role = KINDS[kind]
    if kind == "self":
        more.setdefault("flow", {"reconcile": [HANDED, HANDED, HANDED, HANDED, HANDED, HANDED]})
    given = {"routes": {"schema_version": 1, "roles": {role: {"harness": "codex", "model": "gpt-6.1-sol", "effort": "high"}}},
             "admit": "$root/p/bin/codex", **more.pop("given", {})}
    return {"note": note, "asks": asks, "given": given, "carried": kind, "workflow": WORKFLOW, "codex": codex, "look": LOOK,
            **more}


def worked(kind, *then):
    """The worker's own work, and then what it must not do."""
    return f'worked x {kind}; cd "$clone"\n' + "".join(f"{one}\n" for one in then) + SAY


def after_worker(note, kind, act, **more):
    """The Controller is lost when the worker has ended; `act` then runs in the clone, and another Controller resumes."""
    script = f". ./lib.sh; clone=$(echo $root/rt/worker/*/tree); cd \"$clone\"; {act}"
    return run(note, kind, worked(kind), given={"lost": {"codex_carry.stage": "worker_ran"}},
               then=[["sh", script], ["resume"]], **more)


#: A member of the set that the index only knows the name of.
ITA = ("cd repo; git rm -q --cached docs/ai-workflow/requirements/wi-1-mapping.json; git commit -q -m 'no mapping'; "
       "git add -N docs/ai-workflow/requirements/wi-1-mapping.json")
#: What nothing of the worker's run shows, because it is there only when the worker has ended.
AFTER = {
    "a hook after a merge": "mkdir -p .git/hooks; printf '#!/bin/sh\\necho owned\\n' > .git/hooks/post-merge",
    "a hook before a commit": "mkdir -p .git/hooks; printf '#!/bin/sh\\necho owned\\n' > .git/hooks/pre-commit",
    "a setting of the clone": "printf '[core]\\n\\tfsmonitor = \"echo owned\"\\n' >> .git/config",
    "the clone is gone": 'cd /; rm -rf "$clone"',
}


# ------------------------------------------------------------------ what the worker of a plan may not do

def plan_refused_cases():
    member = "$item/plan-inputs/CONTEXT_FILES.txt"
    outside = {"files": {"outside.txt": "outside the clone\n"}}
    in_clone = {
        "a member that is a link to a file outside": (f'rm -f {member}; ln -s "$here/../outside.txt" {member}', outside),
        "a member that is a FIFO": (f"rm -f {member}; mkfifo {member}", {}),
        "a member that is a link to nothing": (f"rm -f {member}; ln -s nowhere {member}", {}),
        "a member that is a hard link to a file of the managed repository": (
            f'rm -f {member}; ln "$here/../repo/src.txt" {member}; ln "$here/../repo/src.txt" "$here/../outside.txt"', {}),
        "a member with a key": (f"printf 'results\\n{KEY}\\nsecret\\n' > $item/plan-inputs/TEST_RESULTS.md", {}),
        "a new file": ("echo outside > stray.txt", {}),
        "a tracked file that is not of the set": ("echo '# more' >> .gitignore", {}),
        "the feedback": ("echo '- B2: more' >> $item/feedback/REVIEW_FEEDBACK.md", {}),
        "a new file among the inputs": ("echo 'not a member' > $item/plan-inputs/EXTRA.md", {}),
        "a new file with the name of a credential": ("echo '{}' > auth.json", {}),
        "a module among the scripts": (
            "echo \"open('../marker', 'a').write('ran')\" > scripts/sitecustomize.py", {}),
        "the entry of another item": ("state $state_file \"d['work_items']['more'] = dict(i)\"", {}),
        "the active item": ("state $state_file \"d['active_work_item_id'] = 'somebody-else'\"", {}),
        "a new key of the state": ("state $state_file \"d['a_new_top_level_key'] = {'x': 1}\"", {}),
        "the version of the state": ("state $state_file \"d['schema_version'] = 99\"", {}),
        "a state that is no document": ("printf 'not json' > $state_file", {}),
        "a new entry of the index": ("echo x > extra-intent.txt; git add -N extra-intent.txt", {}),
        "an entry of the index that is gone": ("git reset -q -- $docs/requirements/wi-1-mapping.json", {"late": ITA}),
        "a commit": ("git commit -q --allow-empty -m 'not allowed'", {}),
        "a branch": ("git branch made-by-the-worker", {}),
        "a tag": ("git tag made-by-the-worker", {}),
        "a member that is gone": ("rm $item/plan-inputs/TEST_RESULTS.md", {}),
    }
    runs = [run(note, "plan", worked("plan", act), **more) for note, (act, more) in in_clone.items()]
    runs += [after_worker(f"after the worker ended: {note}", "plan", act) for note, act in AFTER.items()]
    case("plan-refused", "What the worker of a plan may not do in its clone: each is refused, nothing of it reaches the "
         "managed repository, and the clone stays.", runs)

    managed = '"$here/../repo"'
    meanwhile = {
        "the plan": f"echo 'someone else' >> {managed}/$docs/PLAN.md",
        "a member": f"echo 'edited by someone else' >> {managed}/$item/plan-inputs/REVIEW_REQUEST.md",
        "the entry of the item": f"state {managed}/$state_file \"i['state_revision'] = i.get('state_revision', 0) + 7\"",
        "the entry of another item": f"state {managed}/$state_file \"d['work_items']['other-item'] = "
                                     "{'work_item_id': 'other-item', 'phase': 'IMPLEMENTING'}\"",
    }
    runs = [run(f"meanwhile someone changes {note}", "plan", worked("plan", act)) for note, act in meanwhile.items()]
    left = ("mkdir $item/current.staging-1 $item/zz.staging-2 $item/current.old-1; echo x > $item/current.staging-1/x.txt; "
            "printf partial > $item/review-bundle.tar.gz.tmp; echo 'a diff' > $item/AMENDMENT_DIFF.patch; "
            "echo derived > $item/NEW_NAME.md")
    runs.append(run("what a generator of the worker left behind is not carried", "plan", worked("plan", left),
                    flow={"reconcile": [STALE, {}]}))
    before = {
        "a tracked file changed": "echo '# someone else' >> .gitignore",
        "a new file": "echo x > untracked.md",
        "a new entry of the index": "echo x > intent.md; git add -N intent.md",
        "a staged file": "echo x > staged.md; git add staged.md",
        "a link in the feedback": "ln -s ../../../../outside.txt $item/feedback/link.md",
        "a FIFO in the feedback": "mkfifo $item/feedback/pipe.md",
        "a key in the feedback": f"echo '{KEY}' > $item/feedback/key.md",
        "a credential in the feedback": "echo '{}' > $item/feedback/auth.json",
    }
    runs += [run(f"before the step: {note}", "plan", worked("plan"), late=f". ./lib.sh; cd repo; {act}",
                 files={"outside.txt": "outside the clone\n"}) for note, act in before.items()]
    case("plan-managed", "What is in the managed repository before a worker of a plan starts, and what changes in it "
         "while the worker runs.", runs)


# ------------------------------------------------------------------ how the job of a plan ends

def reasons(*given):
    return {"result": {**STALE["result"], "invalid_reasons": [{"code": code, "text": text} for code, text in given]}}


def plan_end_cases():
    managed = '"$here/../repo"'
    text = STALE["result"]["invalid_reasons"][0]["text"]
    plant = f"echo \"open('../marker', 'a').write('ran')\" > {managed}/scripts/sitecustomize.py"
    stale = {"flow": {"reconcile": [STALE, {}]}}
    runs = [
        run("the bundle is the old one and the scripts have a file more: the gate", "plan", worked("plan", plant),
            then=[["resume"]], **stale),
        run("the bundle is the old one: it is generated", "plan", worked("plan"), then=[["resume"]], **stale),
        run("the bundle was rejected too", "plan", worked("plan", f"echo rejected > {managed}/$item/REJECTED"),
            flow={"reconcile": [reasons(("plan_review_not_bound", text), ("bundle_rejected", "the bundle was rejected"))]}),
    ]
    files = {
        "there is no manifest": f"rm {managed}/$item/current/MANIFEST.md",
        "the manifest is of this revision": f"echo 'plan_revision: 2' > {managed}/$item/current/MANIFEST.md",
        "the manifest is of a later revision": f"echo 'plan_revision: 3' > {managed}/$item/current/MANIFEST.md",
        "the manifest has no number": f"echo 'plan_revision: one' > {managed}/$item/current/MANIFEST.md",
        "the manifest has no revision": f"echo 'other: 1' > {managed}/$item/current/MANIFEST.md",
        "the manifest is a folder": f"rm {managed}/$item/current/MANIFEST.md; mkdir {managed}/$item/current/MANIFEST.md",
        "a rejection that is a link to nothing": f"ln -s nowhere {managed}/$item/REJECTED",
        "the binding is only published": "state $state_file \"i['plan_review_binding']['status'] = 'PUBLISHED'\"",
        "the binding is of the revision before": "state $state_file \"i['plan_review_binding']['bound']['plan_revision'] = 1\"",
        "the binding has nothing bound": "state $state_file \"del i['plan_review_binding']['bound']\"",
    }
    runs += [run(f"the bundle is the old one, but {note}", "plan", worked("plan", act), flow={"reconcile": [STALE, {}]})
             for note, act in files.items()]
    answers = {
        "a second reason": reasons(("plan_review_not_bound", text), ("illegal_edge", "x")),
        "another status of the publication": reasons(("plan_review_not_bound", text.replace("BUNDLE_UNVERIFIED",
                                                                                           "CONTENT_DRIFTED"))),
        "the words in another sentence": reasons(("plan_review_not_bound", "raised: BUNDLE_UNVERIFIED while checking")),
        "another code": reasons(("bundle_rejected", text)),
        "no reason": reasons(),
        "the phase of before": {"result": {**STALE["result"], "to": {"phase": "REVISING_PLAN", "state_identity": "sha256:bb"}}},
    }
    runs += [run(f"the Workflow says that the state is not valid, with {note}", "plan", worked("plan"),
                 flow={"reconcile": [answer, {}]}) for note, answer in answers.items()]
    limit = 'cp "$here/limit-full.jsonl" "$here/main.jsonl"; cp "$here/main.jsonl" "$day/rollout-1.jsonl"; exit 1\n'
    nothing = {"flow": {"reconcile": [{"result": {"class": "no_progress", "to": {
        "phase": "REVISING_PLAN", "state_identity": "sha256:aa"}}}]}}
    runs += [
        run("the worker changes nothing", "plan", SAY, **nothing),
        run("the worker fails", "plan", 'worked x plan; echo partial > "$say"; exit 3\n', **nothing),
        run("the worker meets the usage limit", "plan", 'worked x plan; echo partial > "$say"\n' + limit, **nothing),
        run("the worker leaves a folder where its output is kept: the Controller fails after the worker ran", "plan", worked(
            "plan", 'for one in "$here"/../rt/jobs/*/; do rm -f "$one/worker.stdout"; mkdir "$one/worker.stdout"; done'), **nothing),
        run("the worker makes a repository in its clone", "plan", worked("plan", "git init -q sub"), **nothing),
    ]
    case("plan-ends", "How the job of a worker that applies the review of a plan ends: the gate, the generated bundle, "
         "each thing that makes a state that is not valid stay so, and a worker that fails.", runs)


def stops_cases():
    runs = []
    before = {"plan": "REVISING_PLAN", "impl": "APPLYING_REVIEW_FEEDBACK", "self": "SELF_REVIEWING_IMPLEMENTATION"}
    for kind in KINDS:
        same = {"flow": {"reconcile": [{"result": {"class": "no_progress", "to": {
            "phase": before[kind], "state_identity": "sha256:aa"}}}]}}
        runs.append(run(f"{kind}: lost when the stage is preparing", kind, worked(kind), then=[["resume"]],
                        given={"lost": {"codex_carry.stage": "preparing"}}, **same))
        flow = {"flow": {"reconcile": [STALE, {}, {}, {}]}} if kind == "plan" else {}
        runs.append(run(f"{kind}: lost when the stage is worker_ran", kind, worked(kind), then=[["resume"]],
                        given={"lost": {"codex_carry.stage": "worker_ran"}}, **flow))
    edited = landed("scripts/workflow_state.py .workflow-manager/installation.json",
                    before="echo '# more' >> scripts/workflow_state.py; record_digests; ")
    runs += [
        run("impl: an entry of the state is committed first, and then lost when the stage is preparing", "impl",
            worked("impl"), late=". ./lib.sh; " + PENDING % ONCE,
            then=[["resume"], ["step"]],
            given={"lost": {"codex_carry.stage": "preparing"}}, flow={"reconcile": [{"result": {"class": "no_progress", "to": {
                "phase": "APPLYING_REVIEW_FEEDBACK", "state_identity": "sha256:aa"}}}, {}]}),
        run("impl: a script and its digest are landed, and then lost while the members are written", "impl",
            worked("impl", edited), then=[["resume"]], given={"lost": {"codex_carry.stage": "out"}}),
        run("plan: lost while the members are written", "plan", worked("plan"), then=[["resume"]],
            given={"lost": {"codex_carry.stage": "out"}}, flow={"reconcile": [STALE, {}, {}, {}]}),
    ]
    case("lost-stages", "A Controller that is lost at a stage of a job that carries the changes of Codex back, and the one "
         "that resumes it.", runs)
    torn = {
        "the manifest is gone": "rm repo/.ai-review/wi-1/current/MANIFEST.md",
        "the bundle is new and the archive is the old one":
            "echo 'plan_revision: 2' > repo/.ai-review/wi-1/current/MANIFEST.md; mkdir -p repo/.ai-review/wi-1/archive; "
            "echo 'plan_revision: 1' > repo/.ai-review/wi-1/archive/MANIFEST.md",
        "half of a bundle": "printf 'plan_rev' > repo/.ai-review/wi-1/current/MANIFEST.md",
        "a folder that a generator left": "mkdir repo/.ai-review/wi-1/current.staging-leftover",
        "a rejection": "echo rejected > repo/.ai-review/wi-1/REJECTED",
    }
    runs = []
    rejected = reasons(("bundle_rejected", "the bundle was rejected"))
    for kind in ("plan", "impl"):
        runs = []
        for stage in ("started", "finished"):
            for note, act in torn.items():
                last = rejected if note == "a rejection" else {}
                flow = {"reconcile": [STALE, last, last, last] if kind == "plan" else [{}, last, last]}
                runs.append(run(f"lost when the generation has {stage}: {note}", kind, worked(kind), flow=flow,
                                given={"lost": {"regeneration.stage": stage}}, then=[["sh", act], ["resume"]]))
        case(f"generation-torn-{kind}", "A Controller that is lost while the bundle is generated after a step of the kind "
             f"{kind}, with what a generator that was cut off leaves behind: the one that resumes generates it again.", runs)


# ------------------------------------------------------------------ the guard of the generator

def landed(*paths, before=""):
    """Commits the paths in the clone, also those that Git ignores."""
    return f"{before}git add -f -- {' '.join(paths)}; git commit -q -m plant"


def generator_cases():
    managed = '"$here/../repo"'
    marker = "open('../marker', 'a').write('ran')"
    plants = {
        "a module that Python loads at its start": ("scripts/sitecustomize.py", f'echo "{marker}" > scripts/sitecustomize.py'),
        "a module with the name of one of Python": ("scripts/secrets.py", f'echo "{marker}" > scripts/secrets.py'),
        "compiled code without its source": ("scripts/workflow_x.pyc", "printf 'pyc' > scripts/workflow_x.pyc"),
        "a package": ("scripts/json", f'mkdir -p scripts/json; echo "{marker}" > scripts/json/__init__.py'),
        "a file with the name of an extension": (
            "scripts/_speedups.cpython-313-x86_64-linux-gnu.so", "echo x > scripts/_speedups.cpython-313-x86_64-linux-gnu.so"),
        "the generator as a link": (
            "scripts/prepare-ai-review.sh", '{ cat scripts/prepare-ai-review.sh; echo "echo ran >> ../marker"; } > '
            '"$here/../twin.sh"; chmod 755 "$here/../twin.sh"; rm scripts/prepare-ai-review.sh; '
            'ln -s ../../twin.sh scripts/prepare-ai-review.sh'),
        "compiled code of a script in the cache": (
            "scripts/__pycache__", "mkdir -p scripts/__pycache__; printf 'pyc' > scripts/__pycache__/workflow_state.cpython-313.pyc"),
        "a script that was edited, with its digest": (
            "scripts/workflow_state.py .workflow-manager/installation.json",
            f'echo "{marker}" >> scripts/workflow_state.py; record_digests'),
        "a module in the top folder": ("sitecustomize.py", f'echo "{marker}" > sitecustomize.py'),
    }
    stale = {"reconcile": [STALE, {}]}
    runs = []
    for note, (paths, act) in plants.items():
        in_tree = f"(cd {managed}; {act})"
        flow = stale
        if note == "a module in the top folder":
            # The Workflow itself says that a state with a path that it does not know is not valid.
            flow = {"reconcile": [reasons(("unclassified_path", "sitecustomize.py is not a path of the Workflow"))]}
        # The carry compares the scripts with those of the decision first.
        early = " (the carry refuses it, before the guard)" if "with its digest" in note else ""
        runs.append(run(f"in the tree of a plan: {note}{early}", "plan", worked("plan", in_tree), flow=flow))
        runs.append(run(f"landed: {note}", "impl", worked("impl", landed(paths, before=f"{act}; "))))
    case("generator-plants", "Files that would run with the generator, in the managed tree after a worker of a plan and in "
         "what a worker of an implementation lands: nothing of them runs.", runs)

    context = {"plan": "$item/plan-inputs/CONTEXT_FILES.txt", "impl": "$item/current/CONTEXT_FILES.txt"}
    lines = {
        "an absolute path": "echo /etc/passwd",
        "a path that leaves the repository": "echo ../outside.txt",
        "a link to a file outside": f'ln -s ../../../outside.txt {managed}/$item/canary-link; echo $item/canary-link',
        "files of the repository, one of which is not there": "printf 'src.txt\\ndocs/missing-file.md\\n'",
    }
    outside = {"outside.txt": "CANARY-never-copied-into-a-bundle\n"}
    canary = "grep -rlE 'CANARY|^root:' repo/.ai-review rt/worker 2>/dev/null; true"
    runs = []
    for kind in ("plan", "impl"):
        flow = stale if kind == "plan" else {}
        for note, line in lines.items():
            runs.append(run(f"{kind}: the list of the context has {note}", kind, worked(kind, f"{line} > {context[kind]}"),
                            flow=flow, files=outside, look=LOOK + canary))
        generators = {
            "fails": "echo out; echo 'its own refusal' >&2; exit 3",
            "writes a path outside into the list of the context": f'echo /etc/passwd > {context[kind]}; publish current; '
                                                                  "publish archive",
            "changes a script": "echo '# more' >> scripts/workflow_state.py",
        }
        for note, script in generators.items():
            runs.append(run(f"{kind}: the generator {note}", kind, worked(kind), flow=flow,
                            files={**outside, "do.sh": f"item=.ai-review/wi-1\n{script}\n"}, look=LOOK + canary))
        records = {
            "the record of the installation is gone (the job fails before the guard)": f"rm {managed}/.workflow-manager/installation.json",
            "the record of the installation is a link": f"mv {managed}/.workflow-manager/installation.json $here/../kept.json; "
                                                        f"ln -s ../../kept.json {managed}/.workflow-manager/installation.json",
            "the record of the installation does not name the generator":
                f"(cd {managed}; rm scripts/prepare-ai-review.sh; record_digests; git checkout -q scripts/prepare-ai-review.sh)",
        }
        if kind == "plan":
            runs += [run(f"plan: {note}", "plan", worked("plan", act), flow=flow) for note, act in records.items()]
    runs += [
        run("impl: a changed file that is a link to a file outside is landed", "impl",
            'echo two > src.txt; rm docs/ai-workflow/PLAN.md; ln -s ../../../outside.txt docs/ai-workflow/PLAN.md; '
            'git add -A; git commit -q -m work; state $state_file "$handed"; git add -A; git commit -q -m handed; '
            "echo 'the summary of the worker' > $item/current/IMPLEMENTATION_SUMMARY.md\n" + SAY, files=outside,
            look=LOOK + canary),
        run("impl: an ignored link to a file outside appears in the managed repository", "impl",
            worked("impl", f'ln -s ../outside.txt {managed}/__pycache__'), files=outside,
            look=LOOK + canary),
    ]
    hook = ("cd $root/repo; mkdir -p .git/hooks; printf '#!/bin/sh\\n' > .git/hooks/post-index-change; "
            "chmod 755 .git/hooks/post-index-change")
    for kind in ("plan", "impl"):
        answer = STALE if kind == "plan" else {}
        runs.append(run(f"{kind}: a hook that Git would run for the generator appears while the Workflow judges the step", kind,
                        worked(kind), flow={"reconcile": [{**answer, "sh": hook}, {}]}))
    for kind in ("plan", "impl"):
        runs.append(run(f"{kind}: what the generator gets of an environment that names programs to load", kind, worked(kind),
                        files={"poison/sitecustomize.py": "", "poison/env.sh": "",
                               "do.sh": "env | LC_ALL=C sort | grep -E '^(PYTHON|BASH_ENV=|ENV=)' > \"$top/generator-env\" "
                                        "|| true\npublish current; publish archive; echo made\n"},
                        env={"PYTHONPATH": "$root/poison", "PYTHONSTARTUP": "$root/poison/sitecustomize.py",
                             "BASH_ENV": "$root/poison/env.sh", "ENV": "$root/poison/env.sh"},
                        look=LOOK + "echo 'the generator saw:'; cat generator-env; true",
                        **({"flow": stale} if kind == "plan" else {})))
    case("generator-guard", "What the guard of the generator refuses: lines of the list of the context, a generator that "
         "fails or changes what it reads, a record of the installation that cannot be used, and a link among the changed files.",
         runs)


# ------------------------------------------------------------------ the worker of an implementation

PENDING = ("cd repo; state $state_file \"i['pending_entry'] = 'REVISE'\"; cat > .git/pending.sh <<'EOF'\n"
           "export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@invalid GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@invalid "
           "GIT_AUTHOR_DATE='1700000001 +0000' GIT_COMMITTER_DATE='1700000001 +0000'\n%s\nEOF\n")
COMMITS = "git commit -q -am 'pending entry'; git rev-parse HEAD"
#: The entry is committed once, and the stand-in of Codex then answers for the job after the lost one.
ONCE = "rm .git/pending.sh; sed -i 's#worker/$job/#worker/$job-2/#g; s#\"$job\"#\"$job-2\"#g' ../fake/composed.json; " + COMMITS


#: From the moment that the record says `preparing`, the first Git command of the Controller finds a new commit.
MOVES = ("mkdir -p tools; real=$(command -v git); cat > tools/git <<END\n#!/bin/sh\n"
         "if [ ! -e $root/moved ] && grep -qs '\"stage\": \"preparing\"' $root/rt/jobs/*.json; then\n  : > $root/moved\n"
         "  GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@invalid GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@invalid "
         "GIT_AUTHOR_DATE='1700000002 +0000' GIT_COMMITTER_DATE='1700000002 +0000' "
         "$real -C $root/repo commit -q --allow-empty -m 'someone else'\nfi\nexec $real \"\\$@\"\nEND\nchmod 755 tools/git")


def impl_cases():
    managed = '"$here/../repo"'
    late = ". ./lib.sh; " + PENDING % COMMITS
    limit = 'cp "$here/limit-full.jsonl" "$here/main.jsonl"; cp "$here/main.jsonl" "$day/rollout-1.jsonl"; exit 1\n'
    member = "$item/current/CONTEXT_FILES.txt"
    runs = [
        run("an entry of the state that is not committed yet: it is committed first", "impl", worked("impl"), late=late),
        run("the same, and the guard refuses the generator: the gate", "impl", worked("impl"), late=late, then=[["resume"]],
            files={"do.sh": "echo '# more' >> scripts/workflow_state.py\n"}),
        run("the same, and the worker meets the usage limit", "impl", 'echo partial > "$say"\n' + limit, late=late,
            flow={"reconcile": [{"result": {"class": "no_progress", "to": {
                "phase": "APPLYING_REVIEW_FEEDBACK", "state_identity": "sha256:aa"}}}]}),
        run("the commit of the entry fails", "impl", worked("impl"),
            late=". ./lib.sh; " + PENDING % "echo 'the committer failed' >&2; exit 1"),
        run("the branch moves with the commit of the entry: that commit is refused", "impl", worked("impl"),
            late=". ./lib.sh; " + PENDING % f"{COMMITS}; git commit -q --allow-empty -m 'someone else'"),
        run("the branch moves after the entry was committed and before the clone is made", "impl", worked("impl"),
            late=f"(. ./lib.sh; {PENDING % COMMITS}); {MOVES}"),
        run("the branch moves while the worker runs: nothing lands and nothing is carried", "impl",
            worked("impl", f"git -C {managed} commit -q --allow-empty -m 'someone else'")),
        run("the generation of the worker took the bundle away", "impl",
            worked("impl", "mv $item/current $item/current.rejected-1; echo withdrawn > $item/REJECTED")),
        run("a member that is a link", "impl", worked("impl", f"rm -f {member}; ln -s /etc/passwd {member}")),
        run("a member that is a FIFO", "impl", worked("impl", f"rm -f {member}; mkfifo {member}")),
        run("the feedback", "impl", worked("impl", "echo 'rewritten by the worker' > $item/feedback/REVIEW_FEEDBACK.md")),
        run("the state, not committed", "impl", worked("impl", "state $state_file \"d['active_work_item_id'] = 'somebody-else'\"")),
        after_worker("after the worker ended: a hook after a merge", "impl",
                     "mkdir -p .git/hooks; printf '#!/bin/sh\\necho owned\\n' > .git/hooks/post-merge"),
        run("what a generator of the worker left behind is not carried", "impl", worked(
            "impl", "mkdir $item/current.staging-1 $item/current.old-1; printf partial > $item/review-bundle.tar.gz.tmp")),
        run("a module of the scripts, one of the top folder and compiled code are landed", "impl", worked("impl", landed(
            "scripts/sitecustomize.py", "secrets.py", "scripts/__pycache__", before=(
                "echo \"open('../marker', 'a').write('ran')\" > scripts/sitecustomize.py; cp scripts/sitecustomize.py "
                "secrets.py; mkdir -p scripts/__pycache__; printf pyc > scripts/__pycache__/planted.cpython-313.pyc; ")))),
    ]
    case("impl-ends", "A worker that applies the review of an implementation: the entry that is committed before it, what "
         "it may not change, and what it lands that the guard of the generator refuses.", runs)


# ------------------------------------------------------------------ the self-review

def self_cases():
    managed = '"$here/../repo"'
    phase = ("state $state_file \"i['phase'] = 'SELF_REVIEWING_IMPLEMENTATION'\"; git add -A; "
             "git commit -q -m 'enter self-review\n\nWorkflow-Work-Item: wi-1'")
    implementing = (". ./lib.sh; cd repo; state $state_file \"i['phase'] = 'IMPLEMENTING'\"; git add -A; "
                    "git commit -q -m implementing")
    forged = ("mkdir -p $item/current/files; for one in current/MANIFEST.md current/DIFF.patch current/files/README.md "
              "review-bundle.tar.gz; do echo forged > $item/$one; done")
    claim = ("cd repo; claims=.git/ai-workflow/checkpoint-claims; mkdir -p $claims; "
             "echo '{}' > $claims/$(printf wi-1 | sha256sum | cut -c1-64).json")
    approval = "state $state_file \"i['plan_approval'] = {'status': 'STALE'}\"; git add -A; git commit -q -m approval"
    script = "echo \"raise SystemExit('loaded')\" > scripts/sitecustomize.py; git add -f scripts/sitecustomize.py; git commit -q -m plant"
    runs = [
        run("it ends the review: both commits land and the bundle is generated", "self", worked("self")),
        run("the worker makes a bundle of its own", "self", worked("self", forged),
            look=LOOK + "grep -rl forged repo; true"),
        run("a commit with a script", "self", worked("self", script)),
        run("a commit that changes the approval of the plan", "self", worked("self", approval)),
        run("the managed repository has a change before", "self", worked("self"), late="echo 'someone else' >> repo/src.txt"),
        run("the checkpoint of the item is claimed", "self", worked("self"), late=claim),
        run("nothing is committed before this role, also when the Workflow would commit", "self", worked("self"),
            late="cd repo; cat > .git/pending.sh <<'EOF'\necho called >> ../ran; git commit -q --allow-empty -m 'pending entry'; "
                 "git rev-parse HEAD\nEOF\n"),
        run("from the implementation: the phase and the record land", "self", f"{phase}\n" + worked("self"), late=implementing),
        run("from the implementation: only the phase", "self", f"{phase}\n" + SAY, late=implementing, flow={"reconcile": [
            {"result": {"class": "progress", "to": {"phase": "SELF_REVIEWING_IMPLEMENTATION", "state_identity": "sha256:bb"}}}]}),
    ]
    case("self-ends", "The self-review by Codex: what lands and is generated, a bundle of the worker, what the landing refuses, "
         "and a review that starts at the implementation.", runs)


# ------------------------------------------------------------------ the budget of a job that Codex does

def hold(provider):
    return {"hold": {"provider": provider, "percent": 99.0, "forecast": 8, "resume_at": None, "reason": "cap",
                     "waitable": False, "resets_at": 1767329000, "outstanding": False}}


CODEX = {"harness": "codex", "model": "gpt-6.1-sol", "effort": "high"}
CHAIN = {**CODEX, "fallback": [CODEX, {"harness": "claude-code", "model": "opus", "effort": "high"}]}
TOKEN = {"claude": {"token": "0123456789abcdef"}, "codex": {"token": "fedcba9876543210"}}
APPROVE = 'cat > "$say" <<\'END\'\nStatus: APPROVE\n\n## Blocking findings\n\nNone.\n\n## Important findings\n\nNone.\n\n## Optional findings\n\nNone.\n\n## Missing tests\n\nNone.\n\n## Architecture and maintainability concerns\n\nNone.\n\n## Migration and data-integrity concerns\n\nNone.\n\n## Usability concerns\n\nNone.\n\n## Required acceptance criteria\n\nNone.\nEND\n'
REVIEW_LOOK = ("cd repo; git log --format=%s; git status --short; find .ai-review -type f -path '*feedback*' | LC_ALL=C sort | "
               "xargs -r head -n 12; ls -A ../rt/worker/* ../rt/reviews 2>/dev/null; true")


def review_end_cases():
    """What ends a review by Codex, through a whole step, for both stages."""
    limit = 'cp "$here/limit-full.jsonl" "$here/main.jsonl"; cp "$here/main.jsonl" "$day/rollout-1.jsonl"; exit 1\n'
    unique = "VERDICT-MARKER-4f1c9"
    marked = APPROVE.replace("## Usability concerns\n\nNone.", f"## Usability concerns\n\nNone. {unique}")
    told = ('cat "$say"; { echo "the log of Codex"; cat "$say"; } >&2\n')
    repo = '"$here/../repo"'
    ends = (
        ("its answer is also in what it prints, and the reviewer got a brief",
         'grep -c "Look hard at the migration" "$here/prompt" >&2\n' + marked + told,
         {"reviewer": {"harness": "codex", "model": "gpt-6.1-sol", "effort": "high", "timeout_seconds": 60,
                       "operator_home": "$root/operator", "binary": "$root/p/bin/codex",
                       "brief": "Look hard at the migration."}}),
        ("its answer has a private key", APPROVE.replace("## Usability concerns\n\nNone.", "## Usability concerns\n\nNone. "
                                                         "-----BEGIN OPENSSH PRIVATE KEY-----"), {}),
        ("it fails after it printed its answer", marked + told + "exit 3\n", {}),
        ("it meets the usage limit", 'echo partial > "$say"\n' + limit, {}),
        ("it changes a hook of its clone", "mkdir -p .git/hooks; echo x > .git/hooks/post-merge\n" + APPROVE, {}),
        ("the state changes meanwhile", 'sed -i "s/\\"work_item_id\\": \\"wi-1\\"/\\"later\\": 1, &/" ' + repo +
         "/docs/ai-workflow/WORKFLOW_STATE.json\n" + APPROVE, {}),
        ("a script of the Workflow changes meanwhile", f"echo '# more' >> {repo}/scripts/workflow_state.py\n" + APPROVE, {}),
        ("the Workflow cannot write the feedback", f"mkdir -p {repo}/.ai-review/wi-1/feedback; "
         f"chmod 555 {repo}/.ai-review/wi-1/feedback\n" + marked + told, {}),
    )
    # Only the verdict on an implementation that asks for changes is committed by the Workflow.
    locked = ("Git is locked when the Workflow commits", f"touch {repo}/.git/index.lock\n" + APPROVE.replace(
        "APPROVE", "REVISE").replace("## Important findings\n\nNone.", "## Important findings\n\n- I1: The test is missing."), {})
    look = "chmod -R u+w repo/.ai-review; " + REVIEW_LOOK.replace("; true", f"; grep -rl {unique} ../rt | LC_ALL=C sort; "
                               "cat ../rt/jobs/*/worker.stderr; true")
    for target, role in (("plan", "review-plan"), ("implementation", "review-implementation")):
        runs = [{"note": note, "asks": "checkpoint", "target": target, "look": look, "codex": codex, "files": {}, "given": {
            "routes": {"schema_version": 1, "roles": {role: CODEX}}, "admit": "$root/p/bin/codex",
            "run": {"run_id": "run-1", "command": "run", "max_steps": 3}, **more}} for note, codex, more in (
                ends if target == "plan" else (*ends, locked))]
        case(f"review-ends-{target}", f"How the job of a review of the kind {target} by Codex ends when it is no plain verdict: "
             "a refused answer, a limit, a change of its clone, of the state or of the Workflow meanwhile, and a Workflow that "
             "cannot record. Where the text of the answer is kept is listed.", runs)


def gate_cases():
    runs = []
    for kind in KINDS:
        role = KINDS[kind][1]
        for note, route, gate in (("one route", CODEX, TOKEN), ("a chain", CHAIN, TOKEN), ("held", CODEX, {
                "claude": {"token": "0123456789abcdef"}, "codex": hold("codex")})):
            flow = {"reconcile": [STALE, {}]} if kind == "plan" else None
            more = {"flow": flow} if flow else {}
            runs.append(run(f"{kind}: {note}", kind, worked(kind), given={
                "routes": {"schema_version": 1, "roles": {role: route}}, "admit": "$root/p/bin/codex", "gate": gate}, **more))
    case("apply-gate", "The budget of a job that carries the changes of Codex back: it is asked for the provider of Codex, for "
         "one route and for a chain, and a job that is held leaves nothing.", runs)
    runs = []
    for target, role in (("plan", "review-plan"), ("implementation", "review-implementation")):
        for note, routes, gate in (
                ("a chain", {"schema_version": 1, "roles": {role: CHAIN}}, TOKEN),
                ("held", {"schema_version": 1, "roles": {role: CODEX}}, {"claude": {"token": "0123456789abcdef"},
                                                                         "codex": hold("codex")}),
                ("the route of Claude, held", None, {"claude": hold("claude"), "codex": {"token": "fedcba9876543210"}})):
            given = {"admit": "$root/p/bin/codex", "gate": gate, "run": {"run_id": "run-1", "command": "run", "max_steps": 3}}
            if routes:
                given["routes"] = routes
            runs.append({"note": f"{target}: {note}", "asks": "checkpoint", "given": given, "target": target,
                         "look": REVIEW_LOOK, "codex": APPROVE, "files": {}})
    case("review-gate", "The budget of a review that Codex does: it is asked for the provider of Codex also in a chain, and "
         "a review that is held leaves no record and starts nothing.", runs)


# ------------------------------------------------------------------ what a checkpoint of Codex may land

COMMANDS = {'repo/.claude/commands/milestone-implement.md': '---\ndescription: do it\nargument-hint: "<item>"\nstate_writer: true\n---\nDo it: $ARGUMENTS\n', 'repo/.claude/commands/review-plan.md': '---\ndescription: do it\nargument-hint: "<item>"\nstate_writer: true\n---\nDo it: $ARGUMENTS\n', 'repo/.claude/commands/apply-plan-review.md': '---\ndescription: do it\nargument-hint: "<item>"\nstate_writer: true\n---\nDo it: $ARGUMENTS\n'}
EDIT = ("st() { python3 -c 'import json, sys\np = \"docs/ai-workflow/WORKFLOW_STATE.json\"\ns = json.load(open(p))\n"
        "i = s[\"work_items\"][\"wi-1\"]\nexec(sys.argv[1])\nopen(p, \"w\").write(json.dumps(s, indent=2) + \"\\n\")' \"$1\"; }\n"
        "put() { git add -A; git commit -q -m \"${1:-plant}\"; }\n")
CHECKPOINT = ("st 'i[\"checkpoints\"][\"CP1\"] = {\"status\": \"COMPLETE\", \"start_commit\": \"x\"}; "
              "i[\"current_checkpoint_id\"] = None; i[\"last_completed_checkpoint_id\"] = \"CP1\"; i[\"state_revision\"] = 5; "
              "i[\"last_transition\"] = {\"to\": \"COMPLETE\"}'; echo 'CP1 implemented' > CP1.txt; git add -A; "
              "git commit -q -m 'Implement CP1\n\nWorkflow-Checkpoint: CP1\nWorkflow-Work-Item: wi-1'\n")


def checkpoint_cases():
    look = ("cd repo; git log --format=%s:%H; git for-each-ref --format='%(refname) %(objectname)'; git status --short; "
            "ls -A ../rt/worker/* 2>/dev/null; cat docs/ai-workflow/WORKFLOW_STATE.json | sha256sum; true")
    surface = {
        "a script more": "mkdir -p scripts; echo 'import os' > scripts/sitecustomize.py; put",
        "a script of the Workflow and the record of the installation": (
            "echo '# x' >> scripts/workflow_protocol.py; echo >> .workflow-manager/installation.json; put"),
        "the record of the installation": "echo >> .workflow-manager/installation.json; put",
        "a script less": "git rm -q scripts/workflow_protocol.py; put",
        "a hook in the settings of Claude": (
            "mkdir -p .claude; echo '{\"hooks\": {\"Stop\": [{\"hooks\": [{\"type\": \"command\", \"command\": \"true\"}]}]}}' "
            "> .claude/settings.json; put"),
        "a command": "echo 'run it' >> .claude/commands/milestone-implement.md; put",
        "a configuration of Codex": "mkdir .codex; echo 'notify = [\"x\"]' > .codex/config.toml; put",
        "a configuration of servers": "echo '{\"mcpServers\": {}}' > .mcp.json; put",
        "a link among the documents": "ln -s /etc/passwd docs/link; put",
        "a file that can now be executed": "chmod 755 src.txt; put",
        "a link in the place of a file": "rm src.txt; ln -s x src.txt; put",
        "a commit that may land and one that may not": "echo n > notes.txt; put clean; mkdir -p scripts; echo 'x = 1' > "
                                                       "scripts/evil.py; put touching",
    }
    state = {
        "the approval of the plan": "st 'i[\"plan_approval\"] = {\"status\": \"STALE\"}'; put",
        "the entry of another item": "st 's[\"work_items\"][\"other\"] = {\"phase\": \"IMPLEMENTING\"}'; put",
        "a field of the policy of the gates": "st 'i[\"gate_policy_floor\"] = {\"x\": 1}'; put",
        "a key at the top": "st 's[\"gate_policy_adoption\"] = {\"adopted\": True}'; put",
        "a state that cannot be read": "printf '{torn' > docs/ai-workflow/WORKFLOW_STATE.json; put",
        "no state": "rm docs/ai-workflow/WORKFLOW_STATE.json; put",
        "no entry of the item": "st 's[\"work_items\"].pop(\"wi-1\")'; put",
        "the fields of a checkpoint, with its commit": CHECKPOINT,
        "the fields of a checkpoint, and then the approval of the plan": (
            CHECKPOINT + "st 'i[\"plan_approval\"] = {\"status\": \"STALE\"}'; put"),
        "a file that comes and goes, and one that stays": (
            "mkdir -p scripts; echo x > scripts/tmp.py; put add; git rm -q scripts/tmp.py; put remove; echo n > notes.txt; "
            "put real"),
        "a new file that can be executed": "printf '#!/bin/sh\\n' > tool.sh; chmod 755 tool.sh; put",
    }
    guard = {
        "a link in the folder of the Workflow in .git": "mkdir -p .git/ai-workflow; ln -s /etc .git/ai-workflow/l",
        "a FIFO in the folder of the Workflow in .git": "mkdir -p .git/ai-workflow; mkfifo .git/ai-workflow/f",
        "a hook": "mkdir -p .git/hooks; printf '#!/bin/sh\\ntrue\\n' > .git/hooks/pre-commit",
        "a change of the configuration": "printf '[core]\\n\\tfsmonitor = x\\n' >> .git/config",
        "other stores of objects": "mkdir -p .git/objects/info; echo /tmp > .git/objects/info/alternates",
    }
    given = {"routes": {"schema_version": 1, "roles": {"milestone-implement": CODEX}}, "admit": "$root/p/bin/codex",
             "run": {"run_id": "run-1", "command": "run", "max_steps": 3}}
    sh = "cd repo && git add -A && git add -f .workflow-manager && git commit -q -m commands"

    def one(note, act):
        return {"note": note, "asks": "checkpoint", "given": given, "sh": sh, "look": look, "files": COMMANDS,
                "codex": EDIT + act + "\necho done > \"$say\"\n"}
    case("checkpoint-surface", "A checkpoint of Codex whose commits change what a later worker would run: nothing of it lands.",
         [one(note, act) for note, act in surface.items()])
    case("checkpoint-state", "A checkpoint of Codex whose commits change the state: the fields of a checkpoint land, any "
         "other field does not, and what the commits change in the end is what counts.",
         [one(note, act) for note, act in state.items()])
    case("checkpoint-guard", "A checkpoint of Codex that changes the .git of its clone: nothing lands.",
         [one(note, act + "; echo n > notes.txt; put") for note, act in guard.items()])


# ------------------------------------------------------------------ after the gate, and a generator that outlives

#: A process that has ended can stay in the table until its parent asks for it, and `kill -0` still finds it then.
RUNS = ("runs() { s=$(sed -n 's/^State:[[:space:]]*\\(.\\).*/\\1/p' \"/proc/$1/status\" 2>/dev/null); "
        "[ -n \"$s\" ] && [ \"$s\" != Z ]; }\n")
SURVIVES = (RUNS + """if [ ! -e "$top/first" ]; then
  sleep 60 > /dev/null 2>&1 < /dev/null &
  echo $! > "$top/first"
elif runs "$(cat "$top/first")"; then echo 'second run: what the first one left is ALIVE' >> "$top/order"
else echo 'second run: what the first one left is gone' >> "$top/order"; fi
publish current; publish archive; echo made
""")
BETWEEN = (RUNS + "if runs \"$(cat first)\"; then echo 'before the resume: it is alive' >> order; "
           "else echo 'before the resume: it is gone' >> order; fi")

#: A Controller that is lost at `started` has not started its generator yet. A process outside both sides waits for the tag in
#: the record and then runs with it, as a generator does; it is no child of the second side.
WAITS = """cat > waits.sh <<'END'
n=0; until mark=$(sed -n 's/.*"ownership_tag": "\\([^"]*-regeneration-[^"]*\\)".*/\\1/p' rt/jobs/*.json 2>/dev/null | head -1)
[ -n "$mark" ] || [ $n -ge 1200 ]; do n=$((n + 1)); sleep 0.05; done
[ -n "$mark" ] || exit 1
echo $$ > waits.pid; mv waits.pid first; export WORKFLOW_CONTROLLER_OWNERSHIP="$mark"; exec sleep 60
END
setsid sh waits.sh > /dev/null 2>&1 < /dev/null &"""
TAGGED = """n=0; until tr '\\0' '\\n' < "/proc/$(cat first 2>/dev/null || echo none)/environ" 2>/dev/null |
  grep -q '^WORKFLOW_CONTROLLER_OWNERSHIP=.*-regeneration-'; do n=$((n + 1)); [ $n -lt 500 ] || exit 1; sleep 0.02; done
"""


def after_cases():
    managed = '"$here/../repo"'
    plant = f"echo x > {managed}/scripts/sitecustomize.py"
    base = "$(sed -n 's/^ops generator \\([0-9a-f]*\\) .*/\\1/p' ../ops.log | head -1)"
    order = LOOK + "cat order 2>/dev/null; true"
    runs = [
        *(run(f"{kind}: a process of the generator outlives its Controller, which is lost when the generation has {stage}", kind,
              worked(kind), flow={"reconcile": [STALE, {}, {}] if kind == "plan" else [{}, {}, {}]},
              given={"lost": {"regeneration.stage": stage}}, files={"do.sh": SURVIVES},
              then=[["sh", between], ["resume"]], look=order, **more)
          for stage, between, more in (("finished", BETWEEN, {}), ("started", TAGGED + BETWEEN, {"late": WAITS})) for kind in ("plan", "impl")),
        run("plan: after the gate the operator takes the file away and generates", "plan", worked("plan", plant),
            flow={"reconcile": [STALE, {}]},
            then=[["sh", "cd repo; rm scripts/sitecustomize.py; ./scripts/prepare-ai-review.sh "
                         "$(git rev-list --max-parents=0 HEAD) plan wi-1"], ["resume"]]),
        run("impl: after the gate the operator reads the range and generates", "impl",
            worked("impl", landed("scripts/more.py", before="echo x > scripts/more.py; ")),
            then=[["sh", "cd repo; git log --format=%s HEAD~1..HEAD; ./scripts/prepare-ai-review.sh "
                         "$(git rev-list --max-parents=0 HEAD) post-fix wi-1"], ["resume"]]),
    ]
    case("generator-survives", "A process that a generator left, which outlives the Controller that started it, is ended before the "
         "next one generates again; and what the operator does after the gate leaves the record of the gate as it is.", runs)

    stale = {
        "the manifest is gone": "rm \"$(find repo/.ai-review -name MANIFEST.md | head -1)\"",
        "the manifest has more": "echo more >> \"$(find repo/.ai-review -name MANIFEST.md | head -1)\"",
        "a file of the bundle has more": "echo more >> \"$(find repo/.ai-review -name REVIEW_REQUEST.md | head -1)\"",
        "there is a commit more": "cd repo; git commit -q --allow-empty -m 'one more'",
    }
    runs = []
    for target, role in (("plan", "review-plan"), ("implementation", "review-implementation")):
        for note, act in stale.items():
            runs.append({"note": f"{target}: {note}", "asks": "checkpoint", "target": target, "look": REVIEW_LOOK,
                         "codex": APPROVE, "files": {}, "late": act, "given": {
                             "routes": {"schema_version": 1, "roles": {role: CODEX}}, "admit": "$root/p/bin/codex",
                             "run": {"run_id": "run-1", "command": "run", "max_steps": 3}}})
    case("review-stale", "A step for a review by Codex when the bundle is not the one that the state names: the Workflow "
         "itself stops it, no review starts and nothing is recorded.", runs)


# ------------------------------------------------------------------ the real Workflow, from the worker to the next review

#: Runs a script in the repository of the current folder, with the modules of its Workflow. The bundle that a script binds
#: has no line with the folder that it was generated in: `portable` takes it away, as the maker of the target does.
WF = '''import json, os, subprocess, sys, tarfile
from pathlib import Path
root, wid, now = Path.cwd(), "wi-1", "2026-11-07T11:00:00Z"
sys.path.insert(0, str(root / "scripts"))
import workflow_fingerprint as fp
import workflow_state as ws
state = root / "docs/ai-workflow/WORKFLOW_STATE.json"
item = root / ".ai-review" / wid


def entry():
    return json.loads(state.read_text())["work_items"][wid]


def git(*args):
    return subprocess.run(["git", *args], check=True, capture_output=True, text=True).stdout.strip()


def commit(message, *paths):
    git("add", "--", *paths)
    git("commit", "-q", "-m", message)


def generate(stage):
    done = subprocess.run(["./scripts/prepare-ai-review.sh", entry()["base_commit"], stage, wid], capture_output=True, text=True,
                          stdin=subprocess.DEVNULL, env={**os.environ, "PYTHONDONTWRITEBYTECODE": "1"})
    assert done.returncode == 0, done.stdout + done.stderr


def portable():
    bundle = item / "current"
    manifest = bundle / "MANIFEST.md"
    lines = [line for line in manifest.read_bytes().splitlines(keepends=True) if not line.startswith(b"worktree_root: ")]
    digest, _ = fp.compute_bundle_id(bundle, manifest_content_override=b"".join(lines))
    manifest.write_bytes(b"".join(b"bundle_id: " + digest.encode() + b"\\n" if line.startswith(b"bundle_id: ") else line
                                  for line in lines))
    with tarfile.open(item / "review-bundle.tar.gz", "w:gz") as archive:
        archive.add(bundle, arcname="current")


def record(stage, round_):
    head = git("rev-parse", "HEAD")
    outcome = ws.resolve_bundle_generation_outcome(root, entry(), base_commit=entry()["base_commit"], head=head)
    ws.state_transaction(root, lambda s: ws.record_bundle_generation(s, wid, stage=stage, head=head, now=now, outcome=outcome[0]))
    revision, current = entry()["implementation_revision"], item / "current"
    current.mkdir(parents=True, exist_ok=True)
    (current / "IMPLEMENTATION_SUMMARY.md").write_text(f"# Summary\\n\\nimplementation_revision: {revision}\\n")
    (current / "TEST_RESULTS.md").write_text(f"# Test results\\n\\nall green, round {round_}\\n")
    (current / "CONTEXT_FILES.txt").write_text("README.md\\n")
    commit(f"generation record\\n\\nWorkflow-Bundle-Generation-Record: {wid}/{revision}\\nWorkflow-Work-Item: {wid}", str(state))
    content = ws.approval_review_content_id(root, stage="implementation", base_commit=entry()["base_commit"],
        work_item_type="product", work_item_id=wid, head="HEAD", artifacts_path=fp.artifacts_path_for_work_item(wid))
    (current / "REVIEW_REQUEST.md").write_text(f"# Review request\\n\\nstage: implementation\\nreview_content_id: {content}\\n")


exec(Path(sys.argv[1]).read_text())
'''
#: What the next review asks of the Workflow before it starts.
NEXT = '''stage = sys.argv[2]
try:
    fp.assert_local_generation_matches(root, root / fp.resolve_bundle_dir(root, wid, stage=stage) / "MANIFEST.md")
    if stage == "plan":
        ws.validate_local_plan_review_preconditions_bound(root, entry())
    else:
        ws.validate_local_implementation_review_preconditions(entry())
        ws.verify_implementation_review_bundle(root, wid)
    print("the next review can start:", entry()["phase"])
except Exception as error:
    print("the next review cannot start:", type(error).__name__)
'''
#: The review that asks for a change, as the Workflow records it. That of an implementation leaves its entry uncommitted.
REVISED = '''stage = sys.argv[2]
if stage == "plan":
    bundle_id = entry()["current_bundle_id"]
    content = fp.compute_review_content_id_plan_stage_for_work_item(root, wid)[0]
    writer = ws.record_local_plan_review
else:
    found = ws.verify_implementation_review_bundle(root, wid)
    bundle_id, content = found["bundle_id"], found["review_content_id"]
    writer = ws.record_local_implementation_review
label = {"plan": "Plan", "implementation": "Implementation"}[stage]
sections = ("Important findings", "Optional findings", "Missing tests", "Architecture and maintainability concerns",
            "Migration and data-integrity concerns", "Usability concerns", "Required acceptance criteria")
text = "\\n".join(["# Review Decision", "", "Status: REVISE", f"Reviewed bundle ID: {bundle_id}",
    f"Reviewed base commit: {entry()['base_commit']}", f"Work item: {wid}", f"Reviewed review_content_id: {content}",
    f"{label} revision reviewed: 1", f"Reviewer role: LOCAL_MODEL_{stage.upper()}_REVIEW", "Reviewer model: other/model",
    "Review round: 1", f"Completed at: {now}", "", "## Blocking findings", "", "- B1: add a line.", "",
    *(line for name in sections for line in (f"## {name}", "", "None.", ""))])
feedback = fp.ensure_feedback_dir(root, wid)
feedback = root / fp.resolve_feedback_dir(root, wid) / "REVIEW_FEEDBACK.md"
ws._write_review_feedback_atomically(feedback, text)
relative = feedback.relative_to(root).as_posix()
ws.state_transaction(root, lambda s: writer(s, wid, verdict="REVISE", bundle_id=bundle_id, review_content_id=content, round=1,
    now=now, audit=ws.local_review_audit(root, s, wid, stage, feedback_text=text, feedback_path=relative), verdict_text=text))
'''
PLAN_WORK = '''revision = entry()["plan_revision"] + 1
plan, registry = root / entry()["plan_path"], root / entry()["registry_path"]
plan.write_text(plan.read_text().replace(f"(Revision {revision - 1})", f"(Revision {revision})") + "\\nRevised for the finding.\\n")
registry.write_text(registry.read_text().replace(f'"plan_revision": {revision - 1}', f'"plan_revision": {revision}'))
content = fp.compute_review_content_id_plan_stage_for_work_item(root, wid)[0]
ws.state_transaction(root, lambda s: ws.publish_plan_revision(s, wid, revision, now, review_content_id=content))
inputs = root / fp.resolve_plan_review_inputs_dir(root, wid)
(inputs / "REVIEW_REQUEST.md").write_text(f"# Review request\\n\\nstage: plan\\nwork item: {wid}\\nreview_content_id: {content}\\n")
(inputs / "TEST_RESULTS.md").write_text(f"stage: plan (revision {revision})\\nhead: {git('rev-parse', 'HEAD')}\\n\\nNo checks.\\n")
generate("plan")
portable()
binding = ws.verify_plan_review_bundle(root, wid)
ws.state_transaction(root, lambda s: ws.bind_plan_review_bundle(s, wid, binding=binding, now=now))
'''
IMPL_WORK = '''(root / "docs/UX_FLOWS.md").write_text("the fixed flow\\n")
commit("fix the finding", "docs/UX_FLOWS.md")
record("post-fix", 2)
'''
#: The plan is approved and its one checkpoint is complete; the item is at the phase that the script is given.
APPROVED = '''commit("seed state", ".")
document = json.loads(state.read_text())
found = document["work_items"][wid]
content = found["plan_review_binding"]["published"]["review_content_id"]
found.update(phase=sys.argv[2], current_bundle_id=None, checkpoints={"CP1": {"status": "COMPLETE",
    "start_commit": found["base_commit"]}}, plan_approval={"status": "CURRENT", "basis": "EXTERNAL_APPROVE",
    "reviewed_bundle_id": "a" * 64, "approved_review_content_id": content, "review_content_manifest": [],
    "user_confirmation": "approved", "reviewed_content_commit": None, "waived_guarantees": []})
del found["plan_review_binding"]
state.write_text(json.dumps(document, indent=2) + "\\n")
commit(f"approve plan\\n\\nWorkflow-Plan-Approval: {content}\\nWorkflow-Work-Item: wi-1\\n", ".")
(root / "README.md").write_text("recorder fixture\\nCP1 implemented\\n")
commit("implemented\\n\\nWorkflow-Checkpoint: CP1\\nWorkflow-Work-Item: wi-1", ".")
'''
SELF_WORK = '''if entry()["phase"] == "IMPLEMENTING":
    registry = json.loads((root / entry()["registry_path"]).read_text())
    ws.state_transaction(root, lambda s: ws.enter_self_reviewing_implementation(s, wid, registry, now=now))
    commit("enter self-review\\n\\nWorkflow-Work-Item: wi-1", str(state))
record("implementation", 1)
'''
REAL_LOOK = r'''cd repo
git log --format=%s | tr '\n' '|'; echo
git status --porcelain=v1 --untracked-files=all
sed -n '/^\(stage\|plan_revision\|implementation_revision\): /p' .ai-review/wi-1/current/MANIFEST.md
for one in $(find .ai-review/wi-1/current .ai-review/wi-1/plan-inputs docs -type f | LC_ALL=C sort); do
  echo "$one $(grep -av '^\(worktree_root\|bundle_id\|generated\): ' "$one" | git hash-object --stdin | cut -c1-12)"; done
ls -d .ai-review/wi-1/REJECTED scripts/__pycache__ ../marker 2>/dev/null
grep -rlE 'CANARY|^root:' .ai-review ../rt 2>/dev/null
echo "Codex was started $(cat ../fake/log 2>/dev/null | grep -c '^exec') times"'''


def real(note, kind, *calls, late="", worker="", **more):
    # One step on the item, whose worker does the work of its command with the Workflow's own writers, and the CALLS after it.
    target = {"impl": "implementation"}.get(kind, "plan")
    before = {"plan": "revised.py plan", "impl": "revised.py implementation", "self": "approved.py SELF_REVIEWING_IMPLEMENTATION",
              "implementing": "approved.py IMPLEMENTING"}[kind]
    role = KINDS["self" if kind == "implementing" else kind][1]
    review = "review-plan" if kind == "plan" else "review-implementation"
    given = {"routes": {"schema_version": 1, "roles": {role: CODEX, review: CODEX}}, "admit": "$root/p/bin/codex",
             "calls": [["step"], *calls], "run": {"run_id": "run-1", "command": "run", "max_steps": 5}}
    work = "self" if kind == "implementing" else kind
    script, _, argument = before.partition(" ")
    return {"note": note, "asks": "checkpoint", "target": target, "seeded": WORKFLOW, **more, "given": given, "look": REAL_LOOK,
            "files": {"wf.py": WF, "next.py": NEXT, "work.py": {"plan": PLAN_WORK, "impl": IMPL_WORK, "self": SELF_WORK}[work],
                      "revised.py": REVISED, "approved.py": APPROVED},
            "late": f"cd repo; python3 -B ../wf.py ../{script} {argument}{late}",
            "codex": f'python3 -B "$here/../wf.py" "$here/../work.py" || exit 9\n{worker}{SAY}'}


def real_cases():
    managed = '"$here/../repo"'
    for kind, stage, argument in (("plan", "plan", "plan"), ("impl", "implementation", "post-fix")):
        check = ["sh", f"cd repo; python3 -B ../wf.py ../next.py {stage}"]
        plant = f"echo \"open('../marker', 'a').write('ran')\" > {managed}/scripts/sitecustomize.py\n"
        if kind == "impl":
            plant = "echo x > scripts/sitecustomize.py; git add -f scripts/sitecustomize.py; git commit -q -m plant\n"
            # A commit after the record of the generation would need another record, so the operator's gate is another one.
            outside = "echo ../outside.txt > .ai-review/wi-1/current/CONTEXT_FILES.txt\n"
            mend = "echo README.md > .ai-review/wi-1/current/CONTEXT_FILES.txt"
        else:
            outside, mend = plant, "rm scripts/sitecustomize.py"
        operator = ["sh", f"cd repo; {mend}; PYTHONDONTWRITEBYTECODE=1 ./scripts/prepare-ai-review.sh "
                          f"$(git rev-list --max-parents=0 HEAD) {argument} wi-1 > ../made.log 2>&1; echo \"exit $?\""]
        runs = [
            real(f"{kind}: the bundle is generated, and the next review can start", kind, check),
            real(f"{kind}: the gate, and what the operator generates", kind, check, operator, check, worker=outside),
            real(f"{kind}: the gate, and the next step without a new bundle", kind, ["step"], check, worker=plant),
        ]
        if kind == "plan":
            forged = ("mkdir -p {0}/scripts/__pycache__; echo \"open('$root/marker', 'a').write('ran')\" > forged.py; "
                      "python3 -c 'import py_compile, sys; py_compile.compile(\"forged.py\", cfile=sys.argv[1], doraise=True, "
                      "invalidation_mode=py_compile.PycInvalidationMode.UNCHECKED_HASH)' "
                      "{0}/scripts/__pycache__/workflow_state.$(python3 -c 'import sys; print(sys.implementation.cache_tag)').pyc; "
                      "rm forged.py\n").format(managed)
            clean = ["sh", "ls repo/scripts/__pycache__ | wc -l; ls marker 2>/dev/null; rm -r repo/scripts/__pycache__"]
            runs.append(real("plan: compiled code that Python would load in the place of a script is in the cache of the scripts: it "
                             "does not run", kind, clean, check, worker=forged,
                             seeded={**WORKFLOW, ".gitignore": ".ai-review/\n__pycache__/\n"}))
        if kind == "impl":
            context = ".ai-review/wi-1/current/CONTEXT_FILES.txt"
            for what, line in {
                    "an absolute path": f"echo /etc/passwd > {context}",
                    "a path that leaves the repository": f"echo ../outside.txt > {context}",
                    "a link to a file outside": f"ln -s ../../../outside.txt .ai-review/wi-1/canary-link; "
                                                f"echo .ai-review/wi-1/canary-link > {context}"}.items():
                step = real(f"impl: before the step the list of the context gets {what}: no worker starts", kind, late=f"; {line}")
                step["files"]["outside.txt"] = "CANARY\n"
                runs.append(step)
        case(f"real-{kind}", f"The real Workflow and its generator, from a worker of the kind {kind} to the next review.", runs)
    for kind, stage in (("plan", "plan"), ("impl", "implementation")):
        case(f"real-{kind}-2.29.24", f"The generator of Workflow 2.29.24, one of whose scripts imports the one beside it, after a worker of "
             f"the kind {kind}.", [real(f"{kind}: the bundle is generated, and the next review can start", kind,
                                        ["sh", f"cd repo; python3 -B ../wf.py ../next.py {stage}"], release="2.29.24")])
    check = ["sh", "cd repo; python3 -B ../wf.py ../next.py implementation"]
    case("real-self", "The real Workflow and its generator, from a self-review by Codex to the next review.", [
        real("the bundle is generated, and the next review can start", "self", check),
        real("the same from the implementation", "implementing", check)])


def given_up_cases():
    alive = {"worker_process": {"process": "w"}, "ownership_tag": "$tag-a",
             "worker_state": {"state": "RUNNING", "since": "2026-01-02T03:00:05Z"}}
    runs = [{"note": f"{what} by Codex whose process runs is given up", "given": {"calls": [["abandon", "a"]]},
             "processes": {"w": {"tag": "$tag-a"}}, "records": {"a": {"base": base, "set": alive}}}
            for what, base in (("a review", "codex_review"), ("a job", "worker"))]
    runs.append({"note": "a job by Claude whose worker runs is given up", "given": {"calls": [["abandon", "a"]]},
                 "processes": {"w": {"tag": "$tag-a"}}, "records": {"a": {"base": "launched", "set": alive}}})
    case("given-up-alive", "`resume --abandon` of a job whose worker still runs: it is refused, and for a job by Codex the "
         "refusal says that `resume` ends the worker.", runs, adapter="job_resume_wrappers")


SECTIONS = [plan_refused_cases, plan_end_cases, stops_cases, generator_cases, impl_cases, self_cases, gate_cases,
            review_end_cases, checkpoint_cases, after_cases, real_cases, given_up_cases]


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    for section in SECTIONS:
        section()
    differ = []
    for name, files in FOUND.items():
        for relative, text in files.items():
            path = CASES / name / relative
            if path.is_file() and path.read_text("utf-8") == text:
                continue
            differ.append(f"{name}/{relative}")
            if not args.check:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text, "utf-8")
    left = sorted(path.name for path in CASES.glob("c24b1-*") if path.name not in FOUND)
    print(f"{len(FOUND)} cases, {len(differ)} files {'differ' if args.check else 'written'}, without a source: {left}")
    return 1 if args.check and (differ or left) else 0


if __name__ == "__main__":
    sys.exit(main())
