#!/usr/bin/env python3
"""Write the c24b2-* cases: whole steps of a worker of Codex, and what a later Controller makes of them.

    gen_c24b2_cases.py           write every case.json and input/scene.json
    gen_c24b2_cases.py --check   exit 1 when the committed ones differ

It never touches expected/: record a new case with `parity.py record`. The scenes are those of
`adapters/job_step_wrappers.py`, whose docstring says what a run holds.
"""
import argparse
import json
import sys
from pathlib import Path

CASES = Path(__file__).resolve().parent.parent / "cases"
START = ["{PYTHON}", "{COMPONENT}/adapters/job_step_wrappers.py", "scene.json", "--"]
PYTHON = ["{PYTHON}", "{COMPONENT}/adapters/py_call.py", "--path", "{ORACLE}", "--path", "{COMPONENT}/adapters",
          "job_step_wrappers.run"]
RUST = ["{RUST_TARGET}/workflow-controller-parity-shim"]
FOUND = {}

COMMAND = "---\ndescription: do it\nargument-hint: \"<item>\"\nstate_writer: true\n---\nDo it: $ARGUMENTS\n"
USER_ONLY = "---\ndescription: only the user\ndisable-model-invocation: true\n---\nUser only.\n"
#: The route of the checkpoint to Codex, and the build of Codex that is admitted.
ROUTES = {"schema_version": 1, "roles": {"milestone-implement": {"harness": "codex", "model": "gpt-6.1-sol", "effort": "high"}}}
LOOK = "cd repo; git log --format=%s:%H; git status --short; git for-each-ref; ls -A ../rt/worker/* 2>/dev/null; true"
#: What every run of a case has when it states nothing else.
COMMON = {
    "asks": "checkpoint", "given": {"routes": ROUTES, "admit": "$root/p/bin/codex"},
    "sh": "cd repo && git add -A && git commit -q -m commands", "look": LOOK,
    "files": {f"repo/.claude/commands/{name}.md": COMMAND for name in ("milestone-implement", "review-plan", "apply-plan-review")}}
NOTHING = {"reconcile": [{"result": {"class": "no_progress", "to": {"phase": "PLANNING", "state_identity": "sha256:aa"}}}]}
WORK = 'echo two >> src.txt; git add -A; git commit -q -m work; echo done > "$say"\n'
TOKEN = "0123456789abcdef"
#: A wait that ends without what it waits for leaves this file, and then the case fails: no recording holds such a run.
GAVE_UP = "work/gave-up"
FAILS = f"[ ! -e {GAVE_UP} ] || {{ cat {GAVE_UP} >&2; exit 1; }}\n"


def until(what, test, top='"$here/.."'):
    """Shell that waits until `test` is true. `top` is the folder of the scene."""
    return (f"n=0; until {test}; do n=$((n + 1)); if [ $n -ge 1500 ]; then echo 'never seen: {what}' >> {top}/{GAVE_UP}; "
            "exit 1; fi; sleep 0.01; done; ")


def given(**more):
    return {**COMMON["given"], **more}


#: Slow cases: each gets a limit of its own (`../test_limits.py`).
LIMITED = frozenset((
    "adopted-policy",
))


def case(label, note, runs, common=None):
    name = f"c24b2-{label}"
    assert name not in FOUND, name
    spec = {"id": name, "kind": "cli", "note": note, "cwd_tree": True,
            "argv": {"python": [*START, *PYTHON], "rust": [*START, *RUST]}}
    if label in LIMITED:
        spec["timeout"] = 300
    own = {**COMMON, **(common or {})}
    shown = []
    for note_, run in runs.items():
        checks = [FAILS] if GAVE_UP in json.dumps(run) else []
        checks += [f"[ -e {run['wait']} ] || exit 1\n"] if "wait" in run else []
        look = {"look": "".join([*checks, run.get("look", own.get("look")) or "true"])} if checks else {}
        shown.append({"note": note_, **run, **look})
    FOUND[name] = spec, {"common": own, "runs": shown}


def command_case(label, note, runs, common):
    """A case of whole commands in a target, under `adapters/cli_target_wrappers.py`."""
    name = f"c24b2-{label}"
    assert name not in FOUND, name
    start = ["{PYTHON}", "{COMPONENT}/adapters/cli_target_wrappers.py", "scene.json"]
    spec = {"id": name, "kind": "cli", "note": note, "cwd_tree": True, "argv": {
        "python": [*start, "--pythonpath", "{ORACLE}", "--", "{PYTHON}", "-s", "-S", "-B", "-P", "-m", "controller"],
        "rust": [*start, "--", "{RUST_TARGET}/workflow-controller-parity-cli"]}}
    FOUND[name] = spec, {"common": common, "runs": [{"note": note, **run} for note, run in runs.items()]}


#: The budget with the reservation that the gate of a run answers.
BUDGET = {"rt/usage.json": {
    "version": 2, "readings": {}, "lapsed": {}, "ledger": [], "settled": {}, "spend": {"run": {}, "repository": {}},
    "reservations": {TOKEN: {
        "provider": "codex", "role": "milestone-implement", "model": "gpt-6.1-sol", "repository": "/r", "run_id": "run-1",
        "job_id": None, "created_at": 1767323000, "renewed_at": 1767323000, "expires_at": 1767330200, "rolled_over": 0,
        "five_hour": {"amount": 8, "start": 10, "window_resets_at": 1900000000},
        "weekly": {"amount": 1, "start": 2, "window_resets_at": 1900500000},
        "baseline": {"five_hour": {"start": 10, "window_resets_at": 1900000000},
                     "weekly": {"start": 2, "window_resets_at": 1900500000}}}}}}
RESERVED = {"given": given(gate={"token": TOKEN}), "files": {**COMMON["files"], **BUDGET}}
HOLD = {"provider": "codex", "percent": 91.5, "forecast": 8, "resume_at": 1767330000, "reason": "five_hour_pause",
        "waitable": True, "resets_at": 1767329000, "outstanding": False}
#: What the folder of the job holds, beside the clone.
LEFT = "; ls -A ../rt/worker/*/codex-home 2>/dev/null; true"
LIMIT = 'cp "$here/limit-full.jsonl" "$here/main.jsonl"; cp "$here/main.jsonl" "$day/rollout-1.jsonl"; '
#: The folder of the job, before it starts, in which nothing can be made or removed.
SHUT = "mkdir -p rt/worker/$job/tree; chmod 555 rt/worker/$job"
#: A file in the clone that no commit has.
LATER = "echo x > later.txt\n"


#: An operator who signed in to Codex in the home folder.
OF_HOME = "mkdir -p ../.codex && cp op/codex/auth.json ../.codex/"
#: A reservation is renewed three times in its time.
OFTEN = {"path": "/s.toml", "values": {"usage.reservation_seconds": 1}}
RENEWED = until("the renewal", 'grep -q \'"renewed_at": 1767323045\' "$here/../rt/usage.json"')
#: The budget as it was while the worker ran, with another time of the renewal, for longer than four renewals take.
PUT_BACK = ("cd $root; cp rt/usage.json work/settled; sed 's/\"renewed_at\": 1767323045/\"renewed_at\": 1767323002/' fake/reserved "
            "> rt/usage.json; grep -q 1767323002 rt/usage.json || exit 1; sleep 1.5; "
            "grep -o '\"renewed_at\": [0-9]*' rt/usage.json; cp work/settled rt/usage.json")
#: Figures with a price, one of which no float can hold.
TOO_BIG = ('big=$(printf "%0400d" 0 | tr 0 9); sed -i "s/\\"input_tokens\\": 5/\\"input_tokens\\": $big, '
           '\\"cached_input_tokens\\": 0, \\"cache_write_input_tokens\\": 0, \\"output_tokens\\": 1/" "$day/rollout-1.jsonl"; '
           'grep -q "$big" "$day/rollout-1.jsonl" || exit 9; ')


def worker_cases():
    case("worker-runs", "A worker of Codex that ends: what it said, its command line, its credentials and its figures.", {
        "it says something, and its command line": {
            "codex": 'printf "[%s]\\n" "$@" > "$here/argv"; echo the run said this; echo a transcript line >&2; ' + WORK,
            "look": LOOK + "; cat ../fake/argv"},
        "it says something, and then a resume reads its record": {
            "codex": WORK, "given": given(calls=[["step"], ["resume"]])},
        "it gets new credentials": {
            "codex": 'echo \'{"token": "rotated"}\' > "$CODEX_HOME/auth.json"; ' + WORK,
            "look": LOOK + "; cat ../op/codex/auth.json" + LEFT},
        "a usage limit of which no window tells": {
            "codex": 'cp "$here/limit.jsonl" "$here/main.jsonl"; cp "$here/main.jsonl" "$day/rollout-1.jsonl"; echo partial > "$say"; exit 1\n'},
        "it writes a hook, and the Workflow sees progress": {"codex": WORK + "echo x > .git/hooks/post-merge\n", **RESERVED},
        "the variable of the home of Codex is empty": {
            "env": {"CODEX_HOME": ""}, "late": OF_HOME},
        "the variable of the home of Codex is not set": {"env": {"CODEX_HOME": None}, "late": OF_HOME},
        "no file tells its final message": {"codex": WORK + 'rm "$say"; mkdir "$say"\n'},
        "its reservation is renewed while it runs": {
            "codex": RENEWED + 'grep -o \'"renewed_at": [0-9]*\' "$here/../rt/usage.json" > "$here/renewed"; ' + WORK,
            "files": RESERVED["files"], "look": LOOK + "; cat ../fake/renewed",
            "given": given(gate={"token": TOKEN}, controller_settings=OFTEN)},
        "no renewal comes after its end: the reservation is put back, with an old time": {
            "codex": RENEWED + 'cp "$here/../rt/usage.json" "$here/reserved"; ' + WORK, "files": RESERVED["files"],
            "given": given(gate={"token": TOKEN}, controller_settings=OFTEN, calls=[["step"], ["sh", PUT_BACK]])},
        "its figures are too big for a price": {"codex": TOO_BIG + WORK},
    })
    case("worker-refused", "A worker of Codex that is not started, or whose launch fails: the record, the reservation, and what stays of the job's folder.", {
        "the command is only for a person": {"files": {**COMMON["files"], "repo/.claude/commands/milestone-implement.md": USER_ONLY}},
        "there is no folder of commands": {"late": "cd repo && git rm -q -r .claude/commands && git commit -q -m less"},
        "the Workflow names no command: the step stops at a gate, before a job": {"answer": {"action": {"invocation": "not a command"}}},
        "the budget holds": {"given": given(gate={"hold": HOLD})},
        "the clone cannot be checked out: Git refuses a name of the commit": {
            "late": "cd repo && echo x > 'git~1' && git -c core.protectNTFS=false add -A && "
                    "git -c core.protectNTFS=false commit -q -m odd",
            "look": "ls -A rt/worker/* 2>/dev/null; true"},
        "a file is where a folder of the job goes": {"late": "mkdir -p rt/worker/$job; touch rt/worker/$job/home", **RESERVED},
        "the same, and the folder cannot be cleared": {"late": SHUT},
        "the build is not verified, and the folder cannot be cleared": {"given": given(admit=None), "late": SHUT},
        "after it ran its home is a link": {"codex": WORK + 'mv "$CODEX_HOME" "$CODEX_HOME.x"; ln -s codex-home.x "$CODEX_HOME"\n'},
        "after it ran the file of its output is gone": {
            "codex": WORK + 'rm "$here/../rt/jobs/"c21m-*/worker.stdout\n',
            **RESERVED},
    }, {"look": LOOK + LEFT})
    case("landing", "The end of a landing in a whole step: a clone that is kept, and a run that the launcher does not trust.", {
        "the clone has a file that is not committed": {"codex": WORK + LATER},
        "the clone has a file that is not committed, and the worker fails": {"codex": WORK + LATER + "exit 3\n", "flow": NOTHING},
        "the clone has a file that is not committed, and nothing is landed": {"codex": 'echo done > "$say"\n' + LATER, "flow": NOTHING},
        "a repository in the clone": {"codex": WORK + "git init -q sub\n"},
        "the build of Codex changed while it ran": {
            "codex": WORK + 'echo >> "$here/../p/lib/node_modules/@openai/codex/package.json"\n'},
        "the worker makes 201 commits": {
            "codex": 'for n in $(seq 201); do git commit -q --allow-empty -m "$n" || exit 9; done; echo done > "$say"\n',
            "look": "cd repo; git log --format=%s:%H; git status --short; git for-each-ref; git -C ../rt/worker/*/tree rev-list --count HEAD"},
        "the folder of the Controller comes into the managed repository while the worker runs": {
            "late": "echo /inside >> repo/.git/info/exclude",
            "codex": WORK + 'top=$(cd "$here/.." && pwd); mv "$top/rt" "$top/repo/inside" && ln -s repo/inside "$top/rt" || exit 9\n'},
    }, {"look": LOOK + LEFT})
    case("limit", "A worker of Codex that met the usage limit: with progress, with a run that is not trusted, and before a resume.", {
        "the Workflow sees progress": {"codex": LIMIT + "exit 1\n", **RESERVED},
        "it writes a hook too": {"codex": LIMIT + "echo x > .git/hooks/post-merge; exit 1\n", "flow": NOTHING},
        "nothing changed, and then a resume": {"codex": LIMIT + "exit 1\n", "flow": NOTHING, **RESERVED,
                                               "given": given(gate={"token": TOKEN}, calls=[["step"], ["resume"]])},
    }, {"look": LOOK + LEFT})


#: Writes what the Workflow leaves in the common directory about an amendment of `wi-1`, and its history in the state.
CLAIMS = r"""import hashlib, json, sys
ENTRY = {"requested_at": "t", "resolved_at_plan_revision": 2, "reconciliation_outcome": "same_content",
         "resolved_review_content_id": "abc"}
LATER = ("resolved_at_plan_revision", "reconciliation_outcome", "resolved_review_content_id")


def digest(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode("utf-8")).hexdigest()


def resolution(entry):
    asked = digest({key: value for key, value in entry.items() if key not in LATER})
    return digest({"request_projection_sha256": asked, **{key: entry.get(key) for key in LATER}})


what, root = sys.argv[1], sys.argv[2]
if what == "witness":
    status = sys.argv[3]
    witness = {"schema_version": 1, "work_item_id": "wi-1", "status": status, "amendment_seq": 1,
               "request_projection_sha256": "r"}
    witness.update({"resolution_projection_sha256": resolution(ENTRY)} if status == "RESOLVED" else {"previous": {}})
    name = hashlib.sha256(b"wi-1").hexdigest()
    with open(f"{root}/.git/ai-workflow/checkpoint-claims/{name}.amendment.json", "w") as out:
        json.dump(witness, out)
else:
    path = f"{root}/docs/ai-workflow/WORKFLOW_STATE.json"
    state = json.load(open(path))
    state["work_items"]["wi-1"]["amendment_history"] = [{**ENTRY, "reconciliation_outcome": sys.argv[3]} if what == "history"
                                                         else {"requested_at": "t"}]
    with open(path, "w") as out:
        json.dump(state, out, indent=2)
"""


def claim_cases():
    made = "mkdir -p repo/.git/ai-workflow/checkpoint-claims && "
    witness = made + "python3 claims.py witness repo "
    history = "python3 claims.py history repo {} && " + COMMON["sh"]
    lagging = ("cd repo && git worktree add -q -b lagging ../lagging && cd ../lagging && mkdir -p .workflow-manager"
               " && echo '{\"workflow_version\": \"2.5.1\"}' > .workflow-manager/installation.json"
               " && python3 ../claims.py open . && git add -f -A && git commit -q -m amendment")
    case("claims", "What stands in the managed repository against a checkpoint in a clone: each cause ends the job before a clone is made.", {
        "a file that no commit has": {"late": "echo mine > repo/mine.txt"},
        "the claim is a link to nowhere": {
            "late": made + "ln -s ../nowhere repo/.git/ai-workflow/checkpoint-claims/$(printf wi-1 | sha256sum | cut -c1-64).json"},
        "an amendment is open": {"late": witness + "OPEN"},
        "an amendment is being resolved": {"late": witness + "RESOLVING"},
        "an amendment was resolved, and the branch has not got it": {"late": witness + "RESOLVED"},
        "an amendment was resolved, and the branch says another outcome": {
            "sh": history.format("changed"), "late": witness + "RESOLVED"},
        "an amendment was resolved, and the branch has it": {"sh": history.format("same_content"), "late": witness + "RESOLVED"},
        "another worktree of an old release has an amendment": {"late": lagging},
    }, {"files": {**COMMON["files"], "claims.py": CLAIMS}, "look": LOOK + "; ls -A mine.txt 2>/dev/null; true"})
    commands = {f".claude/commands/{name}.md": COMMAND
                for name in ("apply-plan-review", "apply-implementation-review", "milestone-implement")}
    claimed = "mkdir -p repo/.git/ai-workflow/checkpoint-claims && echo '{}' > repo/.git/ai-workflow/checkpoint-claims/$(printf wi-1 | sha256sum | cut -c1-64).json"
    case("other-route", "A role of Codex that is not the checkpoint: no claim stops it, and a clone that cannot be removed is said.", {
        "a claim of the item": {
            "late": claimed, "codex": 'worked x impl; echo done > "$say"\n'},
        "the clone cannot be removed": {"codex": 'worked x impl; echo done > "$say"; chmod 555 "$clone/.."\n'},
        "the clone cannot be removed, and the worker fails": {"codex": 'worked x impl; echo done > "$say"; chmod 555 "$clone/.."; exit 3\n'},
    }, {"asks": "apply-implementation", "carried": "impl", "workflow": commands, "files": {}, "sh": None,
        "given": {"routes": {"schema_version": 1, "roles": {"apply-implementation-review": {
            "harness": "codex", "model": "gpt-6.1-sol", "effort": "high"}}}, "admit": "$root/p/bin/codex"},
        "look": "cd repo; git log --format=%s; git status --short; ls -A ../rt/worker/* 2>/dev/null; true"})


#: A worker that starts a child in a session of its own, which has the tag of the job as every process of the job has.
NESTED = ("setsid sleep 300 & nested=$!; "
          + until("the session of the child", '[ "$(cut -d" " -f6 /proc/$nested/stat)" = "$nested" ]')
          + '[ "$(cut -d" " -f6 /proc/$nested/stat)" != "$(cut -d" " -f6 /proc/$$/stat)" ] '
          '&& echo "the child has a session of its own" >> "$here/../work/seen"; ')
JOB = 'id=$(basename rt/jobs/c21m-*.json .json); case $id in c21m-*[0-9a-f]) ;; *) exit 1 ;; esac; '
TAGS = 'grep -lsa "$id" /proc/[0-9]*/environ'
COPY = ('[ -e rt/worker/$id/codex-home/auth.json ] && copy="a copy of the credentials" || copy="no copy of the credentials"; '
        'echo "{}, $copy" >> work/seen')
#: Waits until no process has the tag of the job.
NONE = JOB + until("the end of every process of the job", f'[ -z "$({TAGS})" ]', ".") + COPY.format("{}: no process has the tag")
#: The worker and its child have the tag.
SOME = (JOB + f'{TAGS} | sort > work/tagged; [ "$(wc -l < work/tagged)" -ge 2 ] || exit 1; '
        + COPY.format("{}: the worker and its child have the tag"))
#: None of them runs, a short time after the command.
ENDED = (JOB + f'sleep 0.5; {TAGS} | sort > work/later; [ ! -s work/later ] || exit 1; '
         + COPY.format("{}: none of them runs"))


#: Changes the record of the job as a person with an editor would.
CHANGED = ('python3 -c "import json, sys; r = json.load(open(sys.argv[1])); {}; json.dump(r, open(sys.argv[1], \'w\'))" '
           'rt/jobs/c21m-*.json')
#: Ends every process that has the tag of the job of this scene, and waits for their end.
GONE = (JOB + f'for one in $({TAGS} | cut -d/ -f3); do kill -9 $one; done; '
        + until("the end of what was killed", f'[ -z "$({TAGS})" ]', "."))


def ended_cases():
    spawned = until("the process in the record", 'grep -q worker_process "$here/../rt/jobs/"c21m-*.json')
    lost = {"codex": 'echo \'{"token": "rotated"}\' > "$CODEX_HOME/auth.json"; ' + NESTED + 'touch "$here/../work/at"; sleep 300\n',
            "given": given(lost={"worker_process": "there"}), "wait": "work/at"}
    case("ended", "A Controller that ends while its worker of Codex runs with a child in another session: what is left, and what a resume ends.", {
        "Ctrl-C": {
            "codex": spawned + NESTED + 'kill -INT "$(cat "$here/../work/side")"; sleep 300\n',
            "given": given(ctrl_c=True, calls=[["step"], ["sh", NONE.format("after Ctrl-C")], ["resume"],
                                               ["sh", NONE.format("after the resume")]])},
        "lost": {**lost, "then": [["sh", SOME.format("after the loss")], ["resume"],
                                  ["sh", NONE.format("after the resume")]]},
        "lost, and the record says another namespace": {
            **lost, "then": [["sh", CHANGED.format("r['worker_process']['pid_namespace'] = 'pid:[4026539999]'")],
                             ["sh", SOME.format("before the resume")], ["resume"], ["sh", ENDED.format("after the resume")],
                             ["step"], ["sh", ENDED.format("after the step")]]},
        "lost, and the record does not say its process": {
            **lost, "then": [["sh", CHANGED.format("del r['worker_process']")], ["resume"],
                             ["sh", NONE.format("after the resume")]]},
        "lost, and its processes ended": {
            **lost, "then": [["sh", GONE], ["sh", NONE.format("after their end")], ["resume"],
                             ["sh", NONE.format("after the resume")]]},
        "lost, and the operator signed in again": {
            **lost, "then": [["sh", "echo '{\"token\": \"of the operator\"}' > op/codex/auth.json"], ["resume"],
                             ["sh", NONE.format("after the resume")]]},
    }, {"flow": NOTHING, "look": LOOK + "; cat ../work/seen ../op/codex/auth.json"})


def read_cases():
    kept = {"code": "CodexCloneKept", "clone": "$root/rt/worker/c24b2-a/tree",
            "message": "the Codex worker's clone is kept on disk; remove it with rm -rf of exactly this path when its commits no longer matter"}
    command_case("kept-clone-read", "A job that finished and names the clone it could not remove: the commands that read it.", {
        "a finished job with a clone that is kept": {"records": {"c24b2-a": {"base": "finished", "set": {
            "updated_at": "2026-01-02T03:10:00Z", "reconciliation_evidence": kept}}}},
    }, {"calls": [["status"], ["--json", "status"], ["explain", "repo"], ["--json", "explain", "repo"]]})


#: The stand-in for Codex says that its folders are those of one job. This makes it say those of the second.
BOUND = 'cd $root; sed -i "s|/worker/$job|/worker/$job-2|g; s|\\"$job\\"|\\"$job-2\\"|g" fake/composed.json; grep -c "/worker/$job-2" fake/composed.json'


def chain_cases():
    def chain(role, *entries):
        first, *rest = ({"harness": harness, "model": model, "effort": "high"} for harness, model in entries)
        return given(routes={"schema_version": 1, "roles": {role: {**first, "fallback": rest}}})
    codex, claude = ("codex", "gpt-6.1-sol"), ("claude-code", "opus")
    case("chain", "A role with a chain of harnesses: a worker that fails is not started again with the next one, and a resume chooses nothing.", {
        "the worker of the first one fails, and then another step": {
            "codex": WORK + "exit 3\n", "flow": NOTHING,
            "given": {**chain("milestone-implement", codex, claude), "job_ids": ["$job", "$job-2"],
                      "calls": [["step"], ["sh", BOUND], ["step"]]}},
        "the Controller is lost, and a resume": {
            "codex": 'touch "$here/../work/at"; sleep 300\n', "flow": NOTHING, "wait": "work/at",
            "given": {**chain("milestone-implement", codex, claude), "lost": {"worker_process": "there"}},
            "then": [["resume"]]},
    })


def review_cases():
    claude = {"harness": "claude", "model": "claude-opus-5-5", "effort": "high", "timeout_seconds": 60,
              "operator_home": "$root/operator", "binary": "$root/cbin/claude", "brief": "Be strict."}
    codex = {"harness": "codex", "model": "gpt-6.1-sol", "effort": "high", "timeout_seconds": 60,
             "operator_home": "$root/operator", "binary": "$root/bin/codex", "brief": "Be strict."}

    def lowered_for(gate):
        return {"verify": [{"result": {"checks": [{"id": "gate_policy", "status": "warn", "detail": (
            "gate-lowering event: the adoption " + "a" * 64 + " (commit " + "b" * 40 + f") lowers {gate}.require")}]}}]}
    lowered = lowered_for("plan_approval")
    refusal = {"record-external-result": [{"error": {"code": "refused", "message": "refused", "retryable": False, "native": {
        "exception": "DistinctReviewerModelsRequiredError", "message": "plan approval needs another model"}}}]}
    # The window of the reservation had ended when the review started.
    reservation = json.loads(json.dumps(BUDGET).replace("milestone-implement", "external-review")
                             .replace("gpt-6.1-sol", "claude-opus-5-5").replace('"codex"', '"claude"')
                             .replace("1900000000", "1767000000"))
    reserved = {"files": reservation, "given": {"same_provider": claude, "mode": "auto", "mode_source": "cli",
                                                "gate": {"token": TOKEN}}}
    said = 'init; window five_hour allowed 1900000000 0.02; window five_hour allowed 1900000000 0.07; '
    pending = {"status": "FINISHED", "usage.accounting": "pending"}
    refused = {"rt/jobs/c21m-old.json": {
        "schema_version": 2, "kind": "review", "job_id": "c21m-old", "target_repo": "$root/repo", "work_item_id": "wi-1",
        "status": "FAILED", "created_at": "2026-01-01T00:00:00Z", "reconciliation_evidence": {"code": "DistinctReviewerModelsRequired"},
        "review": {"stage": "plan", "state_identity": "sha256:aa", "signal_key": ["warn", True, False, False],
                   "outcome": "record_refused", "launched": True, "refusal_code": "review_models_not_distinct",
                   "code": "DistinctReviewerModelsRequired"}}}

    def mode(name, **more):
        return {"same_provider": claude, "mode": name, "mode_source": "cli", **more}
    case("review-claude", "A review by Claude where the policy allows one provider, in a whole step: its record, its budget, and a refusal by the Workflow.", {
        "Claude approves, with a reservation whose window has ended": {
            **reserved, "claude": said + 'result "$(verdict APPROVE)" "$thought"\n'},
        "Claude asks for changes, after changes since an earlier round": {
            "claude": 'init; result "$(verdict REVISE)" "$thought"\n', "look": "grep 'external round' cbin/prompt.1; true",
            "answer": {"snapshot": {"governing_workflow_version": "2.2", "review_round": {"plan_local": 1, "plan_external": 1}}},
            "files": {"repo/docs/CHANGES_SINCE_REVIEW.md": (
                "review_content_id: " + "d" * 64 + "\n\n## MANUAL_EXTERNAL_PLAN_REVIEW\n\n- a change\n")},
            "flow": {**lowered, "record-external-result": [{"result": {"stage": "plan", "verdict": "REVISE"}}]}},
        "Claude meets its usage limit, with a reservation": {
            **reserved, "claude": 'init; window five_hour allowed 1900000000 0.01; window five_hour rejected 1900000000 0.09; '
                                  'result "You have hit your limit" "" true; exit 1\n'},
        "Claude approves, and the Controller is lost before its charge: a resume takes it from the record": {
            **reserved, "given": {**reserved["given"], "lost": pending}, "claude": said + 'result "$(verdict APPROVE)" "$thought"\n',
            "then": [["resume"]]},
        "the same, and the record has no first reading: the forecast is charged": {
            **reserved, "given": {**reserved["given"], "lost": pending}, "claude": said + 'result "$(verdict APPROVE)" "$thought"\n',
            "then": [["sh", CHANGED.format("assert r['usage'].pop('five_hour_first') is not None")], ["resume"]]},
        "one provider is asked for, and the policy lowers nothing": {
            "given": mode("single-provider"),
            "flow": {"verify": [{"result": {"checks": [{"id": "gate_policy", "status": "pass", "detail": "no policy"}]}}]}},
        "one provider is asked for, and the policy allows it": {"given": mode("single-provider")},
        "Codex reviews in the mode of two providers": {
            "given": {"same_provider": claude, "reviewer": codex, "mode": "cross-model", "mode_source": "file"}},
        "the Workflow refuses the model of the reviewer, and two more steps": {
            "flow": {**lowered, **refusal},
            "given": mode("auto", job_ids=["$job", "$job-2", "$job-3"], calls=[["step"], ["step"], ["step"]])},
        "the Workflow refuses the model of the reviewer of an implementation": {
            "asks": "external-implementation", "given": mode("auto"), "flow": {**lowered_for("technical_approval"), **refusal}},
        "after such a refusal, one provider is asked for": {"files": refused, "given": mode("single-provider")},
        "after such a refusal, a person is to review": {"files": refused, "given": mode("manual")},
        "after such a refusal, Codex reviews": {"files": refused, "given": mode("auto", reviewer=codex)},
        "after such a refusal, Codex reviews in the mode of two providers": {
            "files": refused, "given": mode("cross-model", reviewer=codex)},
    }, {"asks": "external-plan", "outside": "review", "files": {}, "sh": None, "look": None, "flow": lowered,
        "given": mode("auto"), "claude": 'init; result "$(verdict APPROVE)" "$thought"\n'})


# ------------------------------------------------------------------ the real Workflow, under a policy that it adopted

#: Runs a script in the repository of the current folder, with the modules of its Workflow. The bundle that a script binds
#: has no line with the folder that it was generated in: `portable` takes it away, as the maker of the target does.
WF = '''import json, os, subprocess, sys, tarfile
from pathlib import Path
root, wid, now = Path.cwd(), "wi-1", "2026-11-07T11:00:00Z"
sys.path.insert(0, str(root / "scripts"))
import workflow_fingerprint as fp
import workflow_gate_policy as policies
import workflow_state as ws
state, item = root / "docs/ai-workflow/WORKFLOW_STATE.json", root / ".ai-review" / wid
STAGES = {"plan": ("plan_review_stages", "PLAN_REVIEW"), "implementation": ("implementation_review_stages", "IMPLEMENTATION_REVIEW")}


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
    bundle = item / "current"
    manifest = bundle / "MANIFEST.md"
    lines = [line for line in manifest.read_bytes().splitlines(keepends=True) if not line.startswith(b"worktree_root: ")]
    digest, _ = fp.compute_bundle_id(bundle, manifest_content_override=b"".join(lines))
    manifest.write_bytes(b"".join(b"bundle_id: " + digest.encode() + b"\\n" if line.startswith(b"bundle_id: ") else line
                                  for line in lines))
    with tarfile.open(item / "review-bundle.tar.gz", "w:gz") as archive:
        archive.add(bundle, arcname="current")


def bind():
    inputs, head = root / fp.resolve_plan_review_inputs_dir(root, wid), git("rev-parse", "HEAD")
    (inputs / "TEST_RESULTS.md").write_text(f"stage: plan (revision {entry()['plan_revision']})\\nhead: {head}\\n\\nNo checks.\\n")
    generate("plan")
    binding = ws.verify_plan_review_bundle(root, wid)
    ws.state_transaction(root, lambda s: ws.bind_plan_review_bundle(s, wid, binding=binding, now=now))


def record(stage):
    head = git("rev-parse", "HEAD")
    outcome = ws.resolve_bundle_generation_outcome(root, entry(), base_commit=entry()["base_commit"], head=head)[0]
    ws.state_transaction(root, lambda s: ws.record_bundle_generation(s, wid, stage=stage, head=head, now=now, outcome=outcome))
    revision, current = entry()["implementation_revision"], item / "current"
    commit(f"generation record\\n\\nWorkflow-Bundle-Generation-Record: {wid}/{revision}\\nWorkflow-Work-Item: {wid}", str(state))
    content = ws.approval_review_content_id(root, stage="implementation", base_commit=entry()["base_commit"],
        work_item_type="product", work_item_id=wid, head="HEAD", artifacts_path=fp.artifacts_path_for_work_item(wid))
    current.mkdir(parents=True, exist_ok=True)
    (current / "REVIEW_REQUEST.md").write_text(f"# Review request\\n\\nstage: implementation\\nreview_content_id: {content}\\n")
    (current / "IMPLEMENTATION_SUMMARY.md").write_text(f"# Summary\\n\\nimplementation_revision: {revision}\\n")
    (current / "TEST_RESULTS.md").write_text("# Test results\\n\\nall green\\n")
    (current / "CONTEXT_FILES.txt").write_text("README.md\\n")
    generate(stage)


def approved(phase, checkpoints):
    commit("seed state", ".")
    document = json.loads(state.read_text())
    found = document["work_items"][wid]
    content = found.pop("plan_review_binding")["published"]["review_content_id"]
    found.update(phase=phase, current_bundle_id=None, checkpoints=checkpoints, plan_approval={
        "status": "CURRENT", "basis": "EXTERNAL_APPROVE", "reviewed_bundle_id": "a" * 64, "approved_review_content_id": content,
        "review_content_manifest": [], "user_confirmation": "approved", "reviewed_content_commit": None, "waived_guarantees": []})
    state.write_text(json.dumps(document, indent=2) + "\\n")
    commit(f"approve plan\\n\\nWorkflow-Plan-Approval: {content}\\nWorkflow-Work-Item: wi-1\\n", ".")


exec(Path(sys.argv[1]).read_text())
'''
#: The operator adopts a policy that asks for no other model at either gate, as `/adopt-gate-policy` does. The bundle is then
#: that of an earlier commit, so it is generated again; that of an implementation is generated for the first time, for a
#: checkpoint that is complete under an approved plan.
ADOPT = '''stage = sys.argv[2]
if stage == "implementation":
    approved("SELF_REVIEWING_IMPLEMENTATION", {"CP1": {"status": "COMPLETE", "start_commit": entry()["base_commit"]}})
    (root / "README.md").write_text("recorder fixture\\nCP1 implemented\\n")
    commit("implemented\\n\\nWorkflow-Checkpoint: CP1\\nWorkflow-Work-Item: wi-1", ".")
policy = {"schema_version": 1, "gates": {"plan_approval": {"require": []}, "technical_approval": {"require": []}}}
(root / "docs/ai-workflow/GATE_POLICY.json").write_text(json.dumps(policy, indent=2) + "\\n")
commit("gate policy", "docs/ai-workflow/GATE_POLICY.json")
ws.adopt_gate_policy(root, confirmation="I adopt gate_policy " + policies.policy_digest(policy)[:12], now=now)
bind() if stage == "plan" else record("implementation")
'''
#: A local review by a model of Anthropic approves, and the Workflow records it.
LOCAL = '''stage, round_ = sys.argv[2], int(sys.argv[3])
if stage == "plan":
    bundle_id = entry()["current_bundle_id"]
    content = fp.compute_review_content_id_plan_stage_for_work_item(root, wid)[0]
    writer, revision = ws.record_local_plan_review, entry()["plan_revision"]
else:
    found = ws.verify_implementation_review_bundle(root, wid)
    bundle_id, content = found["bundle_id"], found["review_content_id"]
    writer, revision = ws.record_local_implementation_review, entry()["implementation_revision"]
sections = ("Blocking findings", "Important findings", "Optional findings", "Missing tests",
            "Architecture and maintainability concerns", "Migration and data-integrity concerns", "Usability concerns",
            "Required acceptance criteria")
text = "\\n".join(["# Review Decision", "", "Status: APPROVE", f"Reviewed bundle ID: {bundle_id}",
    f"Reviewed base commit: {entry()['base_commit']}", f"Work item: {wid}", f"Reviewed review_content_id: {content}",
    f"{stage.capitalize()} revision reviewed: {revision}", f"Reviewer role: LOCAL_MODEL_{stage.upper()}_REVIEW",
    "Reviewer model: anthropic/claude-opus-5-5", f"Review round: {round_}", f"Completed at: {now}", "",
    *(line for name in sections for line in (f"## {name}", "", "None.", ""))])
fp.ensure_feedback_dir(root, wid)
feedback = root / fp.resolve_feedback_dir(root, wid) / "REVIEW_FEEDBACK.md"
ws._write_review_feedback_atomically(feedback, text)
relative = feedback.relative_to(root).as_posix()
ws.state_transaction(root, lambda s: writer(s, wid, verdict="APPROVE", bundle_id=bundle_id, review_content_id=content,
    round=round_, now=now, audit=ws.local_review_audit(root, s, wid, stage, feedback_text=text, feedback_path=relative),
    verdict_text=text))


def named(s):
    # The policy asks for no model, so the Workflow leaves it out. It is written down, so that both reviewers are of one family.
    key, name = STAGES[stage]
    s["work_items"][wid][key]["LOCAL_MODEL_" + name].update(reviewer_model="anthropic/claude-opus-5-5")
    return s


ws.state_transaction(root, named)
'''
#: The work of `/apply-plan-review` and of `/apply-implementation-review`, with the Workflow's own writers.
APPLY_PLAN = '''revision = entry()["plan_revision"] + 1
plan, registry = root / entry()["plan_path"], root / entry()["registry_path"]
plan.write_text(plan.read_text().replace(f"(Revision {revision - 1})", f"(Revision {revision})") + "\\nRevised for the finding.\\n")
registry.write_text(registry.read_text().replace(f'"plan_revision": {revision - 1}', f'"plan_revision": {revision}'))
content = fp.compute_review_content_id_plan_stage_for_work_item(root, wid)[0]
ws.state_transaction(root, lambda s: ws.publish_plan_revision(s, wid, revision, now, review_content_id=content))
inputs = root / fp.resolve_plan_review_inputs_dir(root, wid)
(inputs / "REVIEW_REQUEST.md").write_text(f"# Review request\\n\\nstage: plan\\nwork item: {wid}\\nreview_content_id: {content}\\n")
bind()
'''
APPLY_IMPLEMENTATION = '''ws.commit_pending_applying_review_feedback_entry(root, wid, attribution=())
(root / "docs/UX_FLOWS.md").write_text("the finding is applied\\n")
commit("apply the finding", "docs/UX_FLOWS.md")
record("post-fix")
'''
#: What the Workflow has recorded: the phase, and who reviewed the stage with which verdict. It wrote the time of the clock
#: beside a verdict, and commits and bundles hold a digest of that: it becomes the time of the scene.
RECORDED = '''import re
state.write_text(re.sub(r"20[0-9]{2}-[0-9]{2}-[0-9]{2}T[0-9:]{8}(\\.[0-9]+)?Z", now, state.read_text()))
key, name = STAGES[sys.argv[2]]
print("phase:", entry()["phase"])
for who in ("LOCAL_MODEL_", "MANUAL_EXTERNAL_"):
    found = (entry().get(key) or {}).get(who + name) or {}
    print(who + name + ":", *(f"{one}={found.get(one)}" for one in ("verdict", "reviewer_model", "run_ref", "round")))
'''


#: An approved plan, the first checkpoint of which is to be done.
READY = 'approved("IMPLEMENTING", {})\n'
#: The work of `/milestone-implement`: the checkpoint starts, is done and is committed.
CHECKPOINT = '''head, registry = git("rev-parse", "HEAD"), json.loads((root / entry()["registry_path"]).read_text())
ws.state_transaction(root, lambda s: ws.transition_checkpoint_in_progress(s, wid, "CP1", start_commit=head, now=now))
(root / "README.md").write_text("recorder fixture\\nCP1 implemented\\n")
ws.state_transaction(root, lambda s: ws.complete_checkpoint(s, wid, "CP1", registry, now=now, repo_root=root))
commit(f"Implement CP1\\n\\nWorkflow-Checkpoint: CP1\\nWorkflow-Work-Item: {wid}\\n", ".")
'''


def judged_cases():
    work = 'python3 -B "$here/../wf.py" "$here/../work.py" || exit 9\n'
    say = 'echo done > "$say"\n'
    case("judged", "The real Workflow judges what a worker of Codex left: the checkpoint that landed, with a clone that goes and one "
         "that stays, and nothing.", {
             "the checkpoint is done": {"codex": work + say},
             "the checkpoint is done, and the clone has a file that is not committed": {"codex": work + say + LATER},
             "nothing is committed": {"codex": say},
         }, {"target": "plan", "files": {"wf.py": WF, "ready.py": READY, "work.py": CHECKPOINT}, "sh": None,
             "seeded": {".claude/commands/milestone-implement.md": COMMAND},
             "late": "cd repo && python3 -B ../wf.py ../ready.py"})


def policy_cases():
    # One program is the reviewer and, in the managed repository, the worker that applies its finding.
    reviewer = (
        "init; round=$n; [ $n = 1 ] && status=REVISE || status=APPROVE; [ $n = 1 ] && found='- I1: Add a line.' || found=None.\n"
        "text=$(verdict $status | sed 's/\\\\n## Blocking findings.*//')\n"
        "for name in 'Blocking findings' 'Important findings' 'Optional findings' 'Missing tests' "
        "'Architecture and maintainability concerns' 'Migration and data-integrity concerns' 'Usability concerns' "
        "'Required acceptance criteria'; do [ \"$name\" = 'Important findings' ] && what=$found || what=None.; "
        "text=\"$text\\\\n## $name\\\\n\\\\n$what\\\\n\"; done\n"
        "result \"$text\" \"$thought\"\n")
    claude = ("case $here in */cbin)\n" + reviewer + ";;\n*)\n"
              "python3 -B \"$here/../wf.py\" \"$here/../apply.py\" > \"$here/applied\" 2>&1 || { cat \"$here/applied\" > \"$here/gave-up\"; exit 9; }\n"
              "turn; eof ;;\nesac\n")
    same = {"harness": "claude", "model": "claude-opus-5-5", "effort": "high", "timeout_seconds": 60,
            "operator_home": "$root/operator", "binary": "$root/cbin/claude", "brief": "Be strict."}

    def loop(stage, apply):
        def script(line):
            return ["sh", f"cd $root/repo && python3 -B ../wf.py ../{line}"]
        told = script(f"recorded.py {stage}")
        return {
            "target": "plan", "files": {"wf.py": WF, "adopt.py": ADOPT, "local.py": LOCAL, "apply.py": apply, "recorded.py": RECORDED},
            "late": f"cd repo && python3 -B ../wf.py ../adopt.py {stage} && python3 -B ../wf.py ../local.py {stage} 1",
            "claude": claude,
            "given": {"same_provider": same, "mode": "auto", "mode_source": "cli", "job_ids": ["$job", "$job-2", "$job-3"],
                      "calls": [told, ["step"], told, ["step"], told, script(f"local.py {stage} 2"), ["step"], told]},
            "look": FAILS + "cd repo; git log --format=%s; git status --short; grep -E '^(Reviewer model|Status):' ../rt/reviews/*-verdict-*.md"}
    case("adopted-policy", "The real Workflow under a policy that it adopted: Claude asks for a change, a worker applies it, and Claude approves.", {
        "the plan": loop("plan", APPLY_PLAN), "the implementation": loop("implementation", APPLY_IMPLEMENTATION),
    }, {"asks": "external-plan", "outside": "review", "files": {}, "sh": None, "given": {}})


def gone_cases():
    abandon = ["resume", "--abandon", "c24b2-a", "repo"]
    block = {"operator_home": "$root/op/codex", "captured_digest": "ab" * 32, "lock_inherited": False, "implementer": True}
    command_case("abandon-target-gone", "A job of Codex is given up while its repository has no Git directory, or is not there: nothing is written until both are back.", {
        "no Git directory, no repository, and both back": {
            "records": {"c24b2-a": {"base": "completed", "set": {"codex_worker": block}}},
            "calls": [{"sh": "mv repo/.git aside"}, abandon, {"sh": "mv aside repo/.git; mv repo moved"}, abandon,
                      {"sh": "mv moved repo"}, abandon]},
    }, {})


def stranger_cases():
    """A case of `adapters/job_resume_wrappers.py`, which ends the processes of a run whatever the run did."""
    name = "c24b2-stranger"
    start = ["{PYTHON}", "{COMPONENT}/adapters/job_resume_wrappers.py", "calls.json", "--"]
    spec = {"id": name, "kind": "cli", "cwd_tree": True,
            "note": "After a restart of the host the number of a lost worker belongs to another process, which a resume leaves alone.",
            "argv": {"python": [*start, "{PYTHON}", "{COMPONENT}/adapters/py_call.py", "--path", "{ORACLE}", "--path",
                                "{COMPONENT}/adapters", "job_resume_wrappers.run"],
                     "rust": [*start, "{RUST_TARGET}/workflow-controller-parity-shim"]}}
    earlier = {"process": "stranger", "with": {"boot_id": "00000000-0000-4000-8000-000000000000"}}
    FOUND[name] = spec, {"common": {}, "runs": [
        {"note": "the worker is of an earlier boot, and its process group is a stranger's", "processes": {"stranger": {}},
         "records": {"a": {"base": "worker", "set": {"worker_process": earlier, "ownership_tag": "$tag-a"}}}}]}


def record_cases():
    """A case of `adapters/job_record_wrappers.py`: the record of a worker of Codex before its worker starts."""
    name = "c24b2-validate-clone"
    start = ["{PYTHON}", "{COMPONENT}/adapters/job_record_wrappers.py", "calls.json", "--"]
    spec = {"id": name, "kind": "cli", "cwd_tree": True,
            "note": "Which blocks of the clone a record may have.",
            "argv": {"python": [*start, "{PYTHON}", "{COMPONENT}/adapters/py_call.py", "--path", "{ORACLE}", "--path",
                                "{COMPONENT}/adapters", "job_record_wrappers.call"],
                     "rust": [*start, "{RUST_TARGET}/workflow-controller-parity-shim"]}}
    launched = json.loads('{"schema_version": 1, "job_id": "job-1", "controller_generation": 5, "target_repo": "$root/repo", "work_item_id": "wi-1", "status": "LAUNCHED", "selected_action": {"declined": false}, "worker_state": {"state": "RUNNING"}, "expected_transition": {"from": "PLANNING"}}')
    launched["worker_state"] = {"state": "STARTING"}
    block = {"operator_home": "$root/op/codex", "captured_digest": "ab" * 32, "lock_inherited": False}
    clone = {"path": "$root/rt/worker/job-1/tree", "branch": "main", "base": "cd" * 20, "guard": {}}
    shapes = [clone, "garbage", {}, None, [], 7]
    records = [{"base": "launched", "set": {"codex_worker": block}},
               *({"base": "launched", "set": {"codex_worker": {**block, "clone": shape}}} for shape in shapes),
               *({"base": "launched", "set": {"codex_worker": shape}} for shape in ("garbage", {}, None, []))]
    calls = {"bases": {"launched": launched}, "setup": json.loads('[{"json": "repo/docs/ai-workflow/WORKFLOW_STATE.json", "value": {"schema_version": 1, "active_work_item_id": null, "work_items": {"wi-1": {"work_item_id": "wi-1", "phase": "PLANNING", "governing_workflow_version": "2.2", "checkpoints": {"CP1": {"status": "PENDING"}}}}}}]'),
             "calls": [{"call": "jobrecord.validate", "note": "the block of the clone, and the block of the worker",
                        "args": {"root": "$root/repo", "generation": 5, "records": records}}]}
    FOUND[name] = spec, calls


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true")
    check = parser.parse_args().check
    for build in (worker_cases, claim_cases, ended_cases, read_cases, chain_cases, review_cases, judged_cases, policy_cases, gone_cases,
                  stranger_cases, record_cases):
        build()
    wanted = {}
    for name, (spec, scene) in FOUND.items():
        wanted[CASES / name / "case.json"] = json.dumps(spec, indent=2, ensure_ascii=False) + "\n"
        held = "calls.json" if "calls.json" in spec["argv"]["rust"] else "scene.json"
        wanted[CASES / name / "input" / held] = json.dumps(scene, indent=1, ensure_ascii=False) + "\n"
    known = {path.name for path in CASES.glob("c24b2-*")}
    wrong = sorted(str(path.relative_to(CASES)) for path, text in wanted.items()
                   if not path.exists() or path.read_text("utf-8") != text)
    wrong += sorted(known - FOUND.keys())
    if check:
        print("\n".join(wrong) or f"{len(FOUND)} cases are as the generator makes them")
        return 1 if wrong else 0
    if known - FOUND.keys():
        print("no longer made:", *sorted(known - FOUND.keys()))
    for path, text in wanted.items():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, "utf-8")
    print(f"{len(FOUND)} cases")
    return 0


if __name__ == "__main__":
    sys.exit(main())
