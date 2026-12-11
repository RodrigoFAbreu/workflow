"""Helpers that the wrappers of more than one slice use (`wrappers/<slice>.py`), moved here
unchanged from the slice that defined them. Each block keeps its slice's section heading."""
from pathlib import Path
import workflow_state
import workflow_state as ws
import tempfile as _tempfile
import workflow_fingerprint as fp
import base64
import os
import subprocess
import subprocess as _subprocess
import types
import itertools
import json
import hashlib
import shutil
import sys as _sys
import contextlib
import copy
import workflow_gate_policy as _gate_policy
import workflow_forge as _forge
import workflow_forge as forge
import workflow_protocol as protocol
import builtins as _builtins


# --- workflow_fingerprint (port step 2a) -------------------------------------

def _b(text):
    return text.encode("latin-1")


# --- workflow_state git transitions (port step 5a) ---------------------------

def _bytes(value):
    return base64.b64decode(value["b64"])


# --- workflow_fingerprint plan-stage pin, staging and stage baselines (port step 2b-ii) -------

def _counter_uuid():
    """`uuid.uuid4().hex` is the counter 1, 2, ... as 32 hex digits (D-005); the Rust side is `SequenceIds`."""
    counter = iter(range(1, 1 << 30))
    fp.uuid = types.SimpleNamespace(uuid4=lambda: types.SimpleNamespace(hex="%032x" % next(counter)))


# --- workflow_state git and IO transitions (port step 5b) ---------------------

def _expand(text, repo_root):
    """`{claims}` is the claims directory, `{token:ID}` the sha256 of ID and `{lifecycle:ID}`
    the lifecycle lock path of work item ID."""
    claims = os.path.join(repo_root, ".git", ws.CLAIMS_RELDIR)
    top = os.path.realpath(os.getcwd())
    text = text.replace("{claims}", claims).replace("{top}", top).replace("{common}", top + "/.git")
    while "{token:" in text:
        start = text.index("{token:")
        end = text.index("}", start)
        text = text[:start] + hashlib.sha256(text[start + 7:end].encode()).hexdigest() + text[end + 1:]
    while "{lifecycle:" in text:
        start = text.index("{lifecycle:")
        end = text.index("}", start)
        text = text[:start] + str(ws.lifecycle_lock_path(Path(repo_root), text[start + 11:end])) + text[end + 1:]
    return text

def _subst(value, repo_root):
    """`_expand` over every string of a JSON value (a claim or an identity document)."""
    if isinstance(value, str):
        return _expand(value, repo_root)
    if isinstance(value, list):
        return [_subst(v, repo_root) for v in value]
    if isinstance(value, dict):
        return {k: _subst(v, repo_root) for k, v in value.items()}
    return value

def _setup(repo_root, steps):
    for step in steps or []:
        if "write" in step:
            path = _expand(step["write"], repo_root)
            os.makedirs(os.path.dirname(path) or ".", exist_ok=True)
            data = _bytes(step) if "b64" in step else _expand(step["text"], repo_root).encode()
            with open(path, "wb") as handle:
                handle.write(data)
        elif "mkdir" in step:
            os.makedirs(_expand(step["mkdir"], repo_root), exist_ok=True)
        elif "symlink" in step:
            path = _expand(step["symlink"], repo_root)
            os.makedirs(os.path.dirname(path) or ".", exist_ok=True)
            os.symlink(_expand(step["to"], repo_root), path)
        elif "remove" in step:
            os.remove(_expand(step["remove"], repo_root))
        elif "rmtree" in step:
            shutil.rmtree(_expand(step["rmtree"], repo_root))
        elif "chmod" in step:
            os.chmod(_expand(step["chmod"], repo_root), int(step["mode"], 8))
        elif "git" in step:
            subprocess.run(["git", *step["git"]], check=True, capture_output=True)
        elif "note_primitive" in step:
            ws._note_primitive_acquired(step["note_primitive"][0], _expand(step["note_primitive"][1], repo_root))
        elif "publish_guard" in step:
            ws._publish_guard(Path(repo_root), step["work_item_id"], _subst(step["publish_guard"], repo_root))
        elif "hold_flock" in step:
            _g5d_hold_flock(_expand(step["hold_flock"], repo_root))
        else:
            raise ValueError("unknown setup step %r" % (step,))

def _claims_listing(repo_root):
    claims = os.path.join(repo_root, ".git", ws.CLAIMS_RELDIR)
    out = {}
    if os.path.isdir(claims):
        for name in sorted(os.listdir(claims)):
            full = os.path.join(claims, name)
            if os.path.islink(full):
                out[name] = "-> " + os.readlink(full)
            elif os.path.isdir(full):
                out[name] = "<dir>"
            else:
                with open(full, "rb") as handle:
                    out[name] = handle.read().decode("latin-1")
    return out

def _evidence(call):
    try:
        return call()
    except Exception as exc:  # noqa: BLE001
        evidence = getattr(exc, "evidence", None)
        if evidence is None:
            raise
        return {"raised": "%s: %s" % (type(exc).__name__, exc), "evidence": evidence}

def _probing(repo_root, probe, result):
    if not probe:
        return result
    return {"result": result, "claims": _claims_listing(repo_root), "held": [list(h) for h in ws.held_primitives()]}


# --- workflow_state git and IO transitions (port step 5c) ---------------------

def _g5c_fixed_temp(root=None):
    names = itertools.count(1)
    _tempfile._get_candidate_names = lambda: ("%08d" % next(names) for _ in itertools.count())
    if root is not None:
        _tempfile.tempdir = root

def _g5c_scrub(value, root):
    if isinstance(value, str):
        return value.replace(root, "<TMP>")
    if isinstance(value, list):
        return [_g5c_scrub(v, root) for v in value]
    if isinstance(value, dict):
        return {k: _g5c_scrub(v, root) for k, v in value.items()}
    return value

def _g5c_in_fixed_tmp(call):
    """`call()` with a private temp root; answers `{result|raised, tmp}` (what is left in the root)."""
    root = _tempfile.mkdtemp(prefix="g5c-tmp-")
    _g5c_fixed_temp(root)
    try:
        try:
            out = {"result": _g5c_scrub(call(), root)}
        except Exception as exc:  # noqa: BLE001
            out = {"raised": ("%s: %s" % (type(exc).__name__, exc)).replace(root, "<TMP>")}
        out["tmp"] = sorted(os.listdir(root))
        return out
    finally:
        shutil.rmtree(root, ignore_errors=True)


# --- workflow_state git transitions (port step 5d) ----------------------------

_G5D_CHILDREN = []

_G5D_HOLD = ("import fcntl,sys,time\nf=open(sys.argv[1],'rb')\nfcntl.flock(f,fcntl.LOCK_EX)\n"
             "print('ready',flush=True)\ntime.sleep(120)")

def _g5d_hold_flock(path):
    child = _subprocess.Popen([_sys.executable, "-I", "-c", _G5D_HOLD, path], stdin=_subprocess.DEVNULL,
                              stdout=_subprocess.PIPE, stderr=_subprocess.DEVNULL)
    child.stdout.readline()
    _G5D_CHILDREN.append(child)


# --- workflow_state git transitions (port step 5e) --------------------------------------------

def _g5e_locked(repo_root, work_item_id, locked, call):
    if not locked:
        return call()
    with ws.lifecycle_lock(Path(repo_root), work_item_id):
        return call()


# --- review-round and manual-verdict helpers of workflow_state (port slice 3c-3) -------------

def _seam_exception(spec):
    name, message = spec["raise"]
    cls = getattr(workflow_state, name, None) or getattr(fp, name, None) or getattr(workflow_state.gate_policy, name)
    return cls(message)

def _seam_call(seam, key):
    spec = (seam or {}).get(key)
    if spec is None:
        raise NotImplementedError("%s is not canned by this case" % key)
    if isinstance(spec, dict) and "raise" in spec:
        raise _seam_exception(spec)
    return spec

@contextlib.contextmanager
def _ps3_seam(seam):
    saved = (
        fp.compute_review_content_id_plan_stage_for_work_item,
        workflow_state.approval_review_content_id,
        workflow_state.gate_policy.effective_policy,
        workflow_state.gate_policy.gate_mode,
    )
    fp.compute_review_content_id_plan_stage_for_work_item = (
        lambda repo_root, work_item_id, **kw: (_seam_call(seam, "plan_id"), {}))
    workflow_state.approval_review_content_id = lambda *a, **kw: _seam_call(seam, "impl_id")
    workflow_state.gate_policy.effective_policy = lambda *a, **kw: _seam_call(seam, "effective")
    if (seam or {}).get("mode") is not None:  # else the real `gate_mode` answers (slice GP-1)
        workflow_state.gate_policy.gate_mode = lambda *a, **kw: _seam_call(seam, "mode")
    try:
        yield
    finally:
        (fp.compute_review_content_id_plan_stage_for_work_item,
         workflow_state.approval_review_content_id,
         workflow_state.gate_policy.effective_policy,
         workflow_state.gate_policy.gate_mode) = saved


# --- workflow_gate_policy, the git-history half (port slice GP-2) -----------------------------

def _gp2_setup(steps):
    for step in steps or []:
        if "write" in step:
            path = step["write"]
            os.makedirs(os.path.dirname(path) or ".", exist_ok=True)
            data = base64.b64decode(step["b64"]) if "b64" in step else step["text"].encode()
            with open(path, "wb") as handle:
                handle.write(data)
        elif "symlink" in step:
            os.makedirs(os.path.dirname(step["symlink"]) or ".", exist_ok=True)
            os.symlink(step["to"], step["symlink"])
        elif "mkdir" in step:
            os.makedirs(step["mkdir"], exist_ok=True)
        elif "remove" in step:
            os.remove(step["remove"])
        elif "git" in step:
            subprocess.run(["git", *step["git"]], check=True, capture_output=True)
        else:
            raise ValueError("unknown setup step %r" % (step,))


# --- workflow_gate_policy, the evidence half (port slice GP-3) --------------------------------

@contextlib.contextmanager
def _gp3_gate_status(gate_status):
    """Cans the two gate wrappers from `gate_status`; `"@native"` runs the real ones (slice 5f)."""
    if gate_status == "@native":
        yield
        return
    names = ("plan_approval_gate_status", "technical_approval_gate_status")
    saved = {n: getattr(workflow_state, n) for n in names}

    def canned(name):
        def answer(repo_root, state, work_item_id):
            if gate_status is None or name not in gate_status:
                raise NotImplementedError("%s is not canned by this case" % name)
            return copy.deepcopy(gate_status[name])
        return answer

    for n in names:
        setattr(workflow_state, n, canned(n))
    try:
        yield
    finally:
        for n, v in saved.items():
            setattr(workflow_state, n, v)


# --- workflow_state step 5f ---------------------------------------------------

def _g5f_git_text(repo_root, *args):
    done = _subprocess.run(["git", *args], cwd=repo_root, capture_output=True)
    return done.stdout.decode("utf-8", "replace") if done.returncode == 0 else None

def _g5f_frame(repo_root, call, setup=None, observe=False, extra=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    out = {}
    try:
        out["result"] = call()
    except Exception as exc:  # noqa: BLE001
        out["raised"] = "%s: %s" % (type(exc).__name__, exc)
        evidence = getattr(exc, "evidence", None)
        if evidence is not None:
            out["evidence"] = evidence
        errors = getattr(exc, "errors", None)
        if isinstance(errors, list):
            out["errors"] = errors
    if os.environ.get("PARITY_KEY_ORDER"):
        for key in ("result", "evidence"):
            if key in out:
                out[key] = json.dumps(out[key], indent=2)
    if observe:
        out["index"] = _g5f_git_text(repo_root, "ls-files", "-s")
        head = _g5f_git_text(repo_root, "rev-parse", "--verify", "-q", "HEAD")
        out["head"] = head.strip() if head else None
    if extra is not None:
        out.update(extra())
    return out

def _g5f_state_path(state_path):
    return {} if state_path is None else {"state_path": Path(state_path)}

def _g5f_forge(run, resolve):
    if run is None or resolve is None:
        raise ValueError("a g5f forge case cans both run and resolve")
    seen = []

    def canned(argv, timeout):
        first = not seen
        seen.append({"argv": list(argv), "timeout": timeout})
        if first:
            if "fails" in run:
                raise forge.ForgeUnavailableError(run["fails"])
            return run["stdout"]
        if "owner_fails" in run:
            raise forge.ForgeUnavailableError(run["owner_fails"])
        return run.get("owner_stdout", run["stdout"])

    return {"run": canned, "resolve": lambda root: dict(resolve)}, (lambda: {"runs": seen})


# --- workflow_protocol (port step 6, slice P2) -------------------------------

def _protocol_error_view(exc):
    return {"ProtocolError": {"code": exc.code, "message": exc.message,
                              "native": protocol.native_of(exc.native), "str": str(exc)}}

def _protocol_call(func, *args):
    try:
        return func(*args)
    except protocol.ProtocolError as exc:
        return _protocol_error_view(exc)

# Builtin classes the two wrappers cannot build alike (str() of a KeyError is the repr of its
# argument, the Unicode errors' and the SyntaxError family's str() read attributes __new__ leaves
# unset, BaseExceptionGroup needs two arguments, the subprocess/json classes are not in the
# modules searched below): refused on both sides with the same LookupError (protocol_ops.rs).
_SPEC_REFUSED_CLASSES = frozenset({
    "KeyError", "UnicodeDecodeError", "UnicodeEncodeError", "UnicodeTranslateError",
    "SyntaxError", "IndentationError", "TabError", "_IncompleteInputError",
    "BaseExceptionGroup", "SubprocessError", "CalledProcessError", "TimeoutExpired",
    "JSONDecodeError",
})

def _captured_of(spec):
    """A `CalledProcessError`'s `stdout`/`stderr` (slice P3): `None`, a `str` (text mode) or
    `{"bytes": <Latin-1 string>}` (bytes mode)."""
    if isinstance(spec, dict):
        return spec["bytes"].encode("latin-1")
    return spec

def _exception_of(spec):
    if spec is None:
        return None
    if "protocol_error" in spec:
        p = spec["protocol_error"]
        return protocol.ProtocolError(p["code"], p["message"], _exception_of(p.get("native")))
    if "called_process" in spec:
        cp = spec["called_process"]
        return _subprocess.CalledProcessError(cp["returncode"], cp["cmd"], output=_captured_of(cp.get("stdout")),
                                              stderr=_captured_of(cp.get("stderr")))
    if "attach" in spec:
        exc = _exception_of(spec["attach"])
        if isinstance(exc, _subprocess.CalledProcessError):
            # setattr would replace what the spec built; Rust keeps the attribute aside (Carried).
            refused = ("returncode", "cmd", "output", "stdout", "stderr")
            for name in spec["attrs"]:
                if name in refused:
                    raise LookupError("attribute " + name + " of a called_process is outside the "
                                      "exception-spec domain of the parity wrappers")
        for name, value in spec["attrs"].items():
            setattr(exc, name, value)
        return exc
    if spec["class"] in _SPEC_REFUSED_CLASSES:
        raise LookupError("exception class " + spec["class"]
                          + " is outside the exception-spec domain of the parity wrappers")
    for module in (ws, fp, _gate_policy, _forge, _builtins):
        cls = getattr(module, spec["class"], None)
        if isinstance(cls, type) and issubclass(cls, BaseException):
            exc = cls.__new__(cls)
            exc.args = (spec["message"],)
            return exc
    raise LookupError("unknown exception class " + spec["class"])


# --- workflow_state step 5g, part 2 ------------------------------------------------------------

class _G5g2Tokens:
    def __init__(self):
        self.count = 0

    def token_hex(self, nbytes=None):
        self.count += 1
        return "%032x" % self.count


# --- step 6, slice P5b-1: the apply-review-feedback binding (p5b1_*) ------------------------------

# `repo_root` becomes `Path`; `_apply_review_bundle_dir` answers `path.as_posix()`.
# `assert_apply_review_feedback_binding` answers a refusal as `{raised, binding, bundle_id}`: the
# exception's `"Class: message"` and its two attributes, `"@unset"` for one it does not carry.
# `setup_entries` (the two functions that read a bundle directory): `[{"path_hex", "content"}]`, files a
# case cannot track because their names are not valid UTF-8 (git on macOS or Windows refuses such a path).
# Each is created from the hex of its bytes (relative to the case's directory), the function runs, and the
# entry is removed again, so the recorded tree holds no such name.
def _p5b1_make_entries(entries):
    made = []
    try:
        for entry in entries or ():
            path = bytes.fromhex(entry["path_hex"])
            os.makedirs(os.path.dirname(path) or b".", exist_ok=True)
            with open(path, "wb") as handle:
                handle.write(entry["content"].encode("utf-8"))
            made.append(path)
    except BaseException:
        _p5b1_remove_entries(made)
        raise
    return made

def _p5b1_remove_entries(made):
    for path in made:
        try:
            os.unlink(path)
        except OSError:
            pass


# --- step 6, slice P5b-2: the REVISING_PLAN rows of next-action (p5b2_*) --------------------------

# `repo_root` is `Path(repo_root)`; a raised ProtocolError is P2's JSON view. Each call runs with a
# private temp directory (`tempfile.tempdir`, made with `mkdtemp` and removed afterwards) and with
# P5b-1's `setup_entries` (bundle entries whose names are not UTF-8) made before it and removed after.
# `p5b2_row_steps`: one `_Context` over steps `{"row", "call"}`, `call` one of `fb`, `round`
# (`_apply_plan_round`) and `predicate` (the row's predicate); a binding result is `{ok, value, error,
# kind, binding, bundle_id}` (the two attributes, `"@unset"` where the exception carries none).
# A sequence outside its domain (`_p5b2_steps_domain`) raises a `ValueError` before any step runs.
def _p5b2_call(setup_entries, call):
    saved_tempdir = _tempfile.tempdir
    root = _tempfile.mkdtemp(prefix="p5b2-tmp-")
    _tempfile.tempdir = root
    made = _p5b1_make_entries(setup_entries)
    try:
        return call()
    except protocol.ProtocolError as exc:
        return _protocol_error_view(exc)
    finally:
        _p5b1_remove_entries(made)
        _tempfile.tempdir = saved_tempdir
        shutil.rmtree(root, ignore_errors=True)
