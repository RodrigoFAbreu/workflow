#!/usr/bin/env python3
"""The cases of `controller.notify` (`c11-*`): the wrappers, and the servers of the cases that send.

1. `pure(calls)` runs functions without a clock or a server. CALL is [NAME, ARG ...]; the result has
   {"ok": VALUE} or {"raised": "Class: message"} for each. `find_credentials` gives the SHA-256 of the
   key in place of the key, and whether `repr` shows it.

2. `run(scene)` drives notifiers through SCENE:
    {"credentials": {...}, "config": {...}, "script": [STEP, ...], "tick": SECONDS, "actions": [ACTION, ...]}
   With "script" the transport is a fake: each request takes the next STEP, and 200 after the last:
    STATUS                                     an answer
    {"unreachable": CLASS, "status": STATUS}   an OSError; with "status" while the body is read
    {"raise": CLASS}                           another exception
    {"hold": STEP}                             wait for the action "release", then STEP
   Without it the real transport sends. ACTION is [NAME, OPTIONS]; see ACTIONS. The clock of the log is
   fixed. The other one starts at 1000 and moves by "tick" at each look and with the action "advance".
   The result has what each action returned, the waits between attempts, the requests of the fake, the
   last time and every file of the runtime root. The lines of events named `bulk` are only counted.

3. `notify_wrappers.py SCENE -- COMMAND [ARG ...]` runs COMMAND (one side) with {"args": [SCENE]} and
   the servers of SCENE["servers"], {NAME: [ANSWER, ...]}: one answer for each connection, and none
   after the last. `@NAME@` in the scene is the port. SCENE["env"] is added to the environment. An
   ANSWER is "hub", which stores events as SignalHub does, or a list of parts:
    "text"                these characters, as Latin-1
    {"tls": CERTIFICATE}  first of all: TLS with a certificate of `workflow-platform/testdata/tls`
    {"unasked": true}     first of all: answer when the client says anything, not after a request
    {"wait": true}        nothing until the client leaves
    {"reset": true}       a reset
    {"ragged": true}      the end of the connection, for TLS without the message that closes it
   It prints the frame, what each server saw (without the two headers in which the HTTP clients differ,
   `User-Agent` and, to a proxy, `Proxy-Connection`), and the places that hold a key: there must be none.
"""
import hashlib
import json
import os
import re
import select
import socket
import ssl
import struct
import subprocess
import sys
import threading
import time
from pathlib import Path

CERTIFICATES = Path(__file__).resolve().parents[4] / "crates/workflow-platform/testdata/tls"
ROOT = "rt"


# ------------------------------------------------------------------ functions

def _resolved(row):
    return {"event_type": row.event_type, "kind": row.kind, "enabled": row.enabled, "category": row.category,
            "severity": row.severity, "sources": dict(row.sources)}


def _tables():
    from controller import notify

    return {"events": dict(notify.EVENT_TABLE), "kinds": notify.KINDS, "outcomes": notify.OUTCOMES,
            "limits": [notify.KEY_LIMIT, notify.QUEUE_LIMIT, notify.BREAKER_FAILURES],
            "seconds": [notify.BREAKER_SECONDS, notify.FLUSH_MARGIN_SECONDS, notify.INTERRUPTED_FLUSH_SECONDS],
            "log": notify.NOTIFICATIONS_LOG, "context": notify.DEFAULT_CONTEXT, "lane": notify.LANE}


def _event(event_type, options, config=None):
    from controller import notify

    return notify.build_event(event_type, events_config=config, **options)


def _credentials(env, url_setting=None, api_key_file_setting=None, home=None):
    from controller import notify

    found = notify.find_credentials(env=env, url_setting=url_setting, api_key_file_setting=api_key_file_setting,
                                    home=home)
    out = {name: getattr(found, name) for name in (
        "url", "url_source", "key", "key_source", "disabled", "disabled_path", "tried", "warnings", "configured")}
    if found.key is not None:
        out["key"] = hashlib.sha256(found.key.encode("utf-8")).hexdigest()
        out["shown"] = found.key in repr(found)
    return out


def pure(calls):
    from controller import notify

    functions = {
        "tables": _tables, "find_credentials": _credentials,
        "build_event": lambda *args: (lambda e: [e.event_type, e.key, e.body, json.dumps(e.body)])(_event(*args)),
        "resolve": lambda *args: _resolved(notify.resolve(*args)),
        "effective_table": lambda config, master: [
            _resolved(row) for row in notify.effective_table(config, master_enabled=master)],
        "config_dir": lambda env, home: str(notify.config_dir(env, home)),
    }
    out = []
    for name, *args in calls:
        try:
            out.append({"ok": (functions.get(name) or getattr(notify, name))(*args)})
        except Exception as exc:
            out.append({"raised": "%s: %s" % (type(exc).__name__, exc)})
    return out


# ---------------------------------------------------------------- the notifier

class _Response:
    def __init__(self, status, error=None):
        self.status, self.error = status, error

    def __enter__(self):
        return self

    def __exit__(self, *_):
        return False

    def read(self):
        if self.error:
            raise self.error


def _exception(name):
    import builtins
    import http.client

    kind = getattr(builtins, name, None) or getattr(socket, name, None) or getattr(http.client, name)
    return kind("made up")


class _Fake:
    """The scripted transport."""

    def __init__(self, script, key):
        self.script, self.key, self.requests = list(script), key, []
        self.held, self.release = threading.Semaphore(0), threading.Semaphore(0)

    def __call__(self, request, timeout):
        from urllib.error import HTTPError

        headers = {name.lower(): value for name, value in request.header_items()}
        headers["authorization"] = headers["authorization"] == "Bearer " + self.key
        if "bulk" not in headers["idempotency-key"]:
            self.requests.append({"url": request.full_url, "headers": dict(sorted(headers.items())),
                                  "body": request.data.decode("ascii"), "timeout": timeout})
        step = self.script.pop(0) if self.script else 200
        if isinstance(step, dict) and "hold" in step:
            step = step["hold"]
            self.held.release()
            self.release.acquire()
        if isinstance(step, int):
            if 200 <= step < 300:
                return _Response(step)
            raise HTTPError(request.full_url, step, "", {}, None)
        error = _exception(step.get("raise") or step["unreachable"])
        if step.get("status"):
            return _Response(step["status"], error)
        raise error


class _Stage:
    def __init__(self, scene):
        self.scene, self.now, self.tick, self.lock = scene, 1000.0, scene.get("tick", 0.0), threading.Lock()
        self.sleeps, self.fake, self.notifier = [], None, None
        if "script" in scene:
            self.fake = _Fake(scene["script"], (scene.get("credentials") or {}).get("key") or "")

    def monotonic(self):
        with self.lock:
            self.now += self.tick
            return self.now

    def new(self, credentials=None, config=None):
        from controller import notify

        self.notifier = notify.Notifier(
            notify.NotifierConfig(**{**self.scene.get("config", {}), **(config or {})}), runtime_root=ROOT,
            credentials=notify.Credentials(**{**self.scene["credentials"], **(credentials or {})}),
            opener=self.fake, sleeper=self.sleeps.append, monotonic=self.monotonic,
            clock=lambda: "2026-10-12T00:00:00Z")

    def emit(self, event, run_id=None, recovered=False):
        self.notifier.emit(_event(event[0], {"repository": "repo", "title": "a title", **event[1]}),
                           run_id=run_id, recovered=recovered)

    def flood(self, count):
        for n in range(count):
            self.emit(["step_done", {"ident": "bulk-%d" % n}])

    def flush(self, timeout=None, interrupted=False, fire=()):
        done, waits = self.notifier._queue.all_tasks_done, 0
        wait = done.wait

        def interrupting(seconds=None):
            nonlocal waits
            waits += 1
            if waits in fire:
                raise KeyboardInterrupt
            return wait(seconds)

        done.wait = interrupting
        try:
            return self.notifier.flush(timeout, interrupted=interrupted)
        finally:
            done.wait = wait

    def warn(self):
        import io

        from controller import notify

        out = io.StringIO()
        notify.warn_once(self.notifier, out)
        return out.getvalue()

    def advance(self, seconds):
        with self.lock:
            self.now += seconds


#: Every action. "held" waits until the fake holds a request.
ACTIONS = {
    "new": _Stage.new, "emit": _Stage.emit, "flood": _Stage.flood, "flush": _Stage.flush, "warn": _Stage.warn,
    "advance": _Stage.advance, "counts": lambda stage: stage.notifier.counts(),
    "inert": lambda stage: [stage.notifier.inert_reason, stage.notifier.active],
    "note": lambda stage, run_id: stage.notifier.note_run_opened(run_id),
    "held": lambda stage: stage.fake.held.acquire() and None,
    "release": lambda stage: stage.fake.release.release(),
}


def _logs():
    out = {}
    for path in sorted(path for path in Path(ROOT).rglob("*") if path.is_file()):
        lines, bulk = [], {}
        for line in path.read_text("utf-8").splitlines():
            if "-bulk-" in line:
                status = json.loads(line)["status"]
                bulk[status] = bulk.get(status, 0) + 1
            else:
                lines.append(line)
        out[str(path)] = {"mode": "0o%o" % (path.stat().st_mode & 0o777), "lines": lines, "bulk": bulk}
    return out


def run(scene):
    os.makedirs(ROOT, exist_ok=True)
    stage = _Stage(scene)
    stage.new()
    results = [ACTIONS[name](stage, **options) for name, options in scene["actions"]]
    return {"results": results, "sleeps": stage.sleeps, "requests": stage.fake.requests if stage.fake else [],
            "now": stage.now, "logs": _logs()}


# ----------------------------------------------------------------- the servers

class Servers:
    def __init__(self, servers):
        self.answers = {name: list(answers) for name, answers in servers.items()}
        self.sockets = {name: socket.create_server(("127.0.0.1", 0)) for name in servers}
        self.ports = {name: sock.getsockname()[1] for name, sock in self.sockets.items()}
        self.log, self.events, self.over = {name: [] for name in servers}, {}, False
        self.threads = [threading.Thread(target=self._accept, args=(name,)) for name in servers]

    def filled(self, value):
        text = json.dumps(value)
        for name, port in self.ports.items():
            text = text.replace(f"@{name}@", str(port))
        return json.loads(text)

    def blanked(self, text):
        for name, port in self.ports.items():
            text = re.sub(rf":{port}(?!\d)", f":@{name}@", text)
        return text

    def __enter__(self):
        for thread in self.threads:
            thread.start()
        return self

    def __exit__(self, *_):
        self.over = True
        for thread in self.threads:
            thread.join()
        for sock in self.sockets.values():
            sock.close()

    def _accept(self, name):
        """One connection after the other: the sender never has two."""
        listener = self.sockets[name]
        listener.settimeout(0.02)
        while True:
            try:
                sock, _ = listener.accept()
            except TimeoutError:
                if self.over:
                    return
                continue
            self.log[name].append("connection")
            sock.setblocking(True)
            try:
                self._answer(name, sock, self.filled(self.answers[name].pop(0)) if self.answers[name] else [])
            except (OSError, EOFError):
                pass
            finally:
                sock.close()

    def _readable(self, sock):
        while not (getattr(sock, "pending", int)() or select.select([sock], [], [], 0.02)[0]):
            if self.over:
                raise EOFError

    def _read(self, sock, data, enough):
        while not enough(data):
            self._readable(sock)
            part = sock.recv(1 << 16)
            if not part:
                raise EOFError
            data += part
        return data

    def _request(self, name, sock):
        head, _, body = self._read(sock, b"", lambda data: b"\r\n\r\n" in data).partition(b"\r\n\r\n")
        first, *lines = head.decode("iso-8859-1").split("\r\n")
        headers = {key.lower(): value for key, value in (line.split(": ", 1) for line in lines)}
        length = int(headers.get("content-length", 0))
        body = self._read(sock, body, lambda data: len(data) >= length)
        for own in ("user-agent", "proxy-connection"):
            headers.pop(own, None)
        self.log[name].append([first, dict(sorted(headers.items())), body.decode("iso-8859-1")])
        return headers, body

    def _answer(self, name, sock, parts):
        if parts and isinstance(parts[0], dict) and "tls" in parts[0]:
            context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            context.load_cert_chain(CERTIFICATES / f"{parts[0]['tls']}.pem", CERTIFICATES / "test-only-server.key.pem")
            self._readable(sock)
            sock, parts = context.wrap_socket(sock, server_side=True), parts[1:]
        headers = body = None
        if parts and isinstance(parts[0], dict) and "unasked" in parts[0]:
            self._readable(sock)
            sock.recv(1 << 16)
            parts = parts[1:]
        else:
            headers, body = self._request(name, sock)
        for part in self._hub(headers, body) if parts == "hub" else parts:
            if isinstance(part, str):
                sock.sendall(part.encode("iso-8859-1"))
            elif "wait" in part:
                self._readable(sock)
                return
            elif "reset" in part:
                time.sleep(0.2)             # what was sent before must have been read
                sock.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
                return
            elif "ragged" in part:
                sock.shutdown(socket.SHUT_WR)
                self._readable(sock)
                return
        if isinstance(sock, ssl.SSLSocket):
            sock.settimeout(5)
            sock = sock.unwrap()
        sock.shutdown(socket.SHUT_WR)
        self._readable(sock)

    def _hub(self, headers, body):
        key, status = headers.get("idempotency-key"), 201
        if not headers.get("authorization", "").startswith("Bearer "):
            status = 401
        elif key in self.events:
            status = 200 if self.events[key] == json.loads(body) else 422
        else:
            self.events[key] = json.loads(body)
        return [f"HTTP/1.1 {status} Any\r\nContent-Length: 2\r\n\r\n{{}}"]


def main(scene, command):
    os.umask(0o022)
    path = Path(scene)
    scene = json.loads(path.read_text("utf-8"))
    path.unlink()                           # it holds a key, and is no output
    keys = [found for text in json.dumps(scene).split('"key": "')[1:] if (found := json.loads('"' + text.split('"')[0] + '"'))]
    with Servers(scene.get("servers", {})) as servers:
        filled = servers.filled(scene)
        env = {name: value for name, value in os.environ.items()
               if not name.upper().startswith("SIGNALHUB_") and not name.upper().endswith("_PROXY")}
        env |= {name: value.replace("@certificates@", str(CERTIFICATES))
                for name, value in filled.get("env", {}).items()}
        done = subprocess.run(command, input=json.dumps({"op": "notify.run", "args": [filled]}).encode(), env=env,
                              capture_output=True)
    out, err = done.stdout.decode("utf-8"), done.stderr.decode("utf-8")
    files = {str(path): path.read_text("utf-8", "replace") for path in Path(ROOT).rglob("*") if path.is_file()}
    leaks = [name for name, text in {"stdout": out, "stderr": err, **files}.items() if any(key in text for key in keys)]
    seen = json.dumps(servers.log, indent=1, ensure_ascii=False)
    for key in keys:
        seen = seen.replace(json.dumps(key, ensure_ascii=False)[1:-1], "<KEY>")
    subprocess.run(["rm", "-r", ROOT], check=True)
    sys.stderr.write(servers.blanked(err))
    sys.stdout.write(servers.blanked(f"{out}\n{seen}\nkeys in: {leaks}\n"))
    return done.returncode


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(main, sys.argv[1], sys.argv[3:])
