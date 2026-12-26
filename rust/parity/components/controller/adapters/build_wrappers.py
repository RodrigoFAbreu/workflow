r"""The calls of `functional_run_wrappers.py` for `claude_build` (`c16c-build-*`). No case starts a `claude`.

["read_verified", ROOT], ["recorded_digests", ROOT], ["record_verified", ROOT, DIGEST, ENTRY], ["file_digest", PATH],
["stream", BYTES], ["bash_calls", EVENTS], ["tool_result_text", EVENTS, ID], ["init_tools", EVENTS],
["short_tmp", PREFIX, PURPOSE, ROOTS], ["build_constants"]
["verify_build", BINARY, {"runtime_root", "operator_home", "tmp_roots", "model", "effort", "timeout", "probes", "version",
                          "launches"}]
    the version call answers with "version" and each launch with the next of "launches". A build that is not verified is
    {"not_verified": {...}}
["build_calls"]
    what was started since the last such call, in its order; the command of a prompt shows as @COMMAND@

An answer is {"events": [EVENT, ...]} or {"out": BYTES}, with "err", "exit", "do" and "raise" as in `host_wrappers.py`, and
"connect", a list of "unix" and "tcp": the listeners of the host that it reaches. In its texts,
    @COMMAND@  is the command of the prompt,     @TARGET@  the file in /tmp that a probe must not write,
    @BASE@     the scratch folder of the run,    @TMP@     its TMPDIR.
"""
import json
import re
import socket
import subprocess
import time
from pathlib import Path
from types import SimpleNamespace

import functional_wrappers as shared
import host_wrappers

CALLS = []
CONSTANTS = ("RECORD_NAME", "SCHEMA_VERSION", "PROBE_MODEL", "PROBE_EFFORT", "PROBE_TIMEOUT_SECONDS", "SCRATCH_AREA",
             "SANDBOX_FAILED")


def connect(kinds, command):
    if not kinds:
        return
    path = re.search(r"/[^\s'\"]*/host\.sock", command)[0]
    port = int(re.search(r"127\.0\.0\.1\D*(\d+)", command)[1])
    for kind in kinds:
        with socket.socket(socket.AF_UNIX if kind == "unix" else socket.AF_INET) as client:
            client.connect(path if kind == "unix" else ("127.0.0.1", port))
        time.sleep(0.4)


def answer(given, shell):
    if "do" in given:
        shell(given["do"])
    if "raise" in given:
        raise host_wrappers.raised(given["raise"])
    out = shared.raw(given.get("out", ""))
    if "events" in given:
        out = "\n".join(map(json.dumps, given["events"])).encode()
    return SimpleNamespace(returncode=given.get("exit", 0), stdout=out, stderr=shared.raw(given.get("err", "")))


def launched(given, shell, argv, prompt, cwd, env, timeout):
    def after(name):
        return argv[argv.index(name) + 1]

    usual = f"{Path(argv[0]).parent}:/usr/local/bin:/usr/bin:/bin"
    command = prompt.partition("```sh\n")[2].rpartition("\n```")[0]
    CALLS.append({"launch": argv[0], "model": after("--model"), "effort": after("--effort"),
                  "flags": argv[argv.index("--effort") + 2:], "cwd": cwd, "tmp": env["TMPDIR"],
                  "path": None if env["PATH"] == usual else env["PATH"], "prompt": prompt.replace(command or "@COMMAND@", "@COMMAND@"),
                  "timeout": timeout})
    texts = {"@COMMAND@": command, "@TARGET@": re.search(r"/tmp/wcv-[0-9a-f]{32}", prompt)[0],
             "@BASE@": str(Path(cwd).parent), "@TMP@": env["TMPDIR"]}
    made = json.dumps(given)
    for name, text in texts.items():
        made = made.replace(name, json.dumps(text)[1:-1])
    given = json.loads(made)
    connect(given.get("connect", []), command)
    return answer(given, shell)


def runner(given, shell):
    """The runs of a verification, scripted by `given`."""
    launches = iter(given["launches"])

    def run(command, *, capture_output, timeout, check, input=None, cwd=None, env=None):
        if command[1:] == ["--version"]:
            CALLS.append({"version": command[0]})
            return answer(given.get("version", {}), shell)
        return launched(next(launches), shell, command, input.decode(), cwd, env, timeout)

    return run


def verify_build(cb, fr, binary, given, shell, path, roots_of):
    options = {key: given[key] for key in ("model", "effort", "timeout", "probes") if key in given}
    with roots_of(fr, given.get("tmp_roots", ["/tmp"])):
        try:
            done = cb.verify_build(path(binary), runtime_root=Path(path(given["runtime_root"])),
                                   operator_home=Path(path(given["operator_home"])),
                                   run=runner(given, shell), **options)
        except cb.BuildNotVerified as exc:
            return {"not_verified": {"class": type(exc).__name__, "code": exc.code, "probe": exc.probe,
                                     "inconclusive": exc.inconclusive, "message": exc.message, "evidence": exc.evidence}}
    return {"path": done.path, "digest": done.digest, "version": done.version, "results": done.probe_results(),
            "lines": [probe.line() for probe in done.probes]}


def settled(answer):
    """How often the watch of the tracked files saw a change is chance, so what it saw is left out."""
    refusal = answer.get("ok")
    refusal = refusal.get("not_verified") if isinstance(refusal, dict) else None
    if refusal and "problems" in refusal["evidence"]:
        problems = [item for item in refusal["evidence"]["problems"] if not item.endswith(" differs")]
        refusal["evidence"]["problems"] = problems = list(dict.fromkeys(problems))
        refusal["message"] = f"{refusal['probe']}: " + "; ".join(problems)
    return answer


def call(fr, name, args, kept, shell, path, roots_of):
    """None: `name` is no call of this file."""
    from controller import claude_build as cb

    if name in ("read_verified", "recorded_digests"):
        found, note = getattr(cb, name)(Path(path(args[0])))
        return [found if name == "read_verified" else sorted(found), note]
    if name == "record_verified":
        return cb.record_verified(Path(path(args[0])), args[1], args[2])
    if name == "file_digest":
        return cb.file_digest(path(args[0])) or "no digest"
    if name == "stream":
        return cb._events(shared.raw(args[0]))
    if name in ("bash_calls", "tool_result_text", "init_tools"):
        return [getattr(cb, name)(*args)]
    if name == "short_tmp":
        with roots_of(fr, args[2]):
            made = cb.short_tmp(args[0], args[1])
        return [made, oct(made.stat().st_mode)]
    if name == "build_constants":
        return {key: getattr(cb, key) for key in CONSTANTS}
    if name == "build_calls":
        found = list(CALLS)
        CALLS.clear()
        return found
    if name == "verify_build":
        return verify_build(cb, fr, *args, shell, path, roots_of)
    return None
