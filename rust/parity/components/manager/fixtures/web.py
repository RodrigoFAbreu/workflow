#!/usr/bin/env python3
"""Servers on this machine for one transfer case, the same for both sides.

    web.py SHIM < {"op", "args": [WEB, DEFAULTS, STEPS]}

`transport_wrappers.run` uses the class for Python; this command does the same around the parity
shim. The result is {"results": the outcome of each step, "log": what the servers saw}. Every
server listens on a port of its own: `@name@` stands for it in the case and in the result, and
`@tls@` for the folder of the test certificates.

WEB is {"servers": {name: SERVER}, "env": {variable: value}}, with "agent": true to log the
User-Agent and "quiet": true to log nothing. A SERVER is one of these:

    {"closed": true}    refuses every connection
    {"full": true}      never completes one
    {"routes": {PATH: ANSWER}, "folder": F, "tls": CERTIFICATE, "ciphers": TLS-1.2-ONLY, "proxy": {"host:port": name}}

The last also takes "connections": N, after which it refuses every other. An unknown path is a file below the folder, or a 404. A proxy answers CONNECT for the hosts that
it lists, as the server of that name, and a plain request likewise. An ANSWER is a list of parts,
and then the connection ends:

    "text"              these characters, as Latin-1
    {"zeros": N}        N zero bytes
    {"drip": "text"}    one character every 20 ms, over and over, until the client leaves
    {"wait": true}      nothing until the client leaves
    {"cut": true}       the end without TLS's closing message
    {"reset": true}     a reset
"""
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

TLS = Path(__file__).resolve().parent / "tls"


class Servers:
    def __init__(self, web):
        self.web, self.log, self.over, self.threads, self.open = web, [], False, [], []
        self.sockets = {name: self._bind(server) for name, server in web["servers"].items()}
        self.ports = {name: sock.getsockname()[1] for name, sock in self.sockets.items()}
        self.env = self.filled(web.get("env", {}))

    def _bind(self, server):
        sock = socket.create_server(("127.0.0.1", 0), backlog=0 if server.get("full") else 16)
        if server.get("closed"):
            sock = self._closed(sock)
        for _ in range(2 if server.get("full") else 0):
            waiting = socket.socket()
            waiting.setblocking(False)
            waiting.connect_ex(sock.getsockname())
            self.open.append(waiting)
        return sock

    @staticmethod
    def _closed(listener):
        """Another socket on the port, which listens to no one and keeps it from others."""
        address = listener.getsockname()
        listener.close()
        sock = socket.socket()
        sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        sock.bind(address)
        return sock

    def filled(self, value):
        text = json.dumps(value).replace("@tls@", str(TLS))
        for name, port in self.ports.items():
            text = text.replace(f"@{name}@", str(port))
        return json.loads(text)

    def blanked(self, text):
        for name, port in self.ports.items():
            text = re.sub(rf":{port}(?!\d)", f":@{name}@", text)
        return text

    def __enter__(self):
        for name, server in self.web["servers"].items():
            if not (server.get("closed") or server.get("full")):
                self._start(self._accept, name, self.sockets[name])
        return self

    def __exit__(self, *_):
        self.over = True
        for thread in self.threads:
            thread.join()
        for sock in [*self.sockets.values(), *self.open]:
            sock.close()

    def _note(self, line):
        if not self.web.get("quiet"):
            self.log.append(line)

    def _start(self, target, *args):
        thread = threading.Thread(target=target, args=args)
        self.threads.append(thread)
        thread.start()

    def _accept(self, name, listener):
        listener.settimeout(0.02)
        left = self.web["servers"][name].get("connections", float("inf"))
        while left:
            try:
                sock, _ = listener.accept()
            except TimeoutError:
                if self.over:               # after the last connection that was waiting
                    return
                continue
            left -= 1
            if not left:
                self.sockets[name] = self._closed(listener)
            self._note(f"{name} connection")
            self._start(self._serve, name, sock)

    def _serve(self, name, sock):
        try:
            sock.setblocking(True)
            self._converse(name, sock)
        except (OSError, EOFError):
            pass
        finally:
            sock.close()

    def _converse(self, name, sock):
        server = self.web["servers"][name]
        if server.get("tls"):
            context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            context.load_cert_chain(TLS / f"{server['tls']}.pem", TLS / "test-only-server.key.pem")
            if server.get("ciphers"):
                context.maximum_version = ssl.TLSVersion.TLSv1_2
                context.set_ciphers(server["ciphers"])
            self._readable(sock)
            sock = context.wrap_socket(sock, server_side=True)
        try:
            self._answer(name, sock)
        finally:
            sock.close()

    def _readable(self, sock):
        while not (getattr(sock, "pending", int)() or select.select([sock], [], [], 0.02)[0]):
            if self.over:
                raise EOFError

    def _request(self, name, sock):
        data = b""
        while b"\r\n\r\n" not in data:
            self._readable(sock)
            part = sock.recv(1 << 16)
            if not part:
                raise EOFError
            data += part
        first, *lines = data.decode("iso-8859-1").split("\r\n\r\n")[0].split("\r\n")
        headers = dict(line.split(": ", 1) for line in lines)
        shown = {key.lower(): value for key, value in headers.items()}
        if not self.web.get("agent"):
            shown.pop("user-agent", None)   # the one case that names it is enough
        if first.startswith("CONNECT "):    # the rest is the client's own business
            first, shown = " ".join(first.split()[:2]), {key: value for key, value in shown.items() if "auth" in key}
        self._note(" ".join([name, first, *(f"{key}={value}" for key, value in sorted(shown.items()))]))
        return first.split(" ")

    def _answer(self, name, sock):
        server = self.web["servers"][name]
        method, target, *_ = self._request(name, sock)
        if "proxy" in server:
            host = target if method == "CONNECT" else target.split("/")[2]
            behind = server["proxy"].get(self.blanked(host))
            if behind is None or isinstance(behind, list):
                return self._send(sock, behind or ["HTTP/1.1 502 Bad Gateway\r\n\r\n"])
            if method == "CONNECT":
                sock.sendall(b"HTTP/1.1 200 Connection established\r\n\r\n")
                return self._converse(behind, sock)
            server, target = self.web["servers"][behind], "/" + target.split("/", 3)[3]
        self._send(sock, self.filled(server.get("routes", {}).get(target)) or self._file(server, target))

    @staticmethod
    def _file(server, target):
        path = Path(server.get("folder", "none") + target)
        if not path.is_file():
            return ["HTTP/1.1 404 Not Found\r\nContent-Length: 4\r\n\r\nnone"]
        data = path.read_bytes()
        return [f"HTTP/1.1 200 OK\r\nContent-Length: {len(data)}\r\n\r\n", data.decode("iso-8859-1")]

    def _send(self, sock, parts):
        for part in parts:
            if isinstance(part, str):
                sock.sendall(part.encode("iso-8859-1"))
            elif "zeros" in part:
                for start in range(0, part["zeros"], 1 << 20):
                    sock.sendall(bytes(min(1 << 20, part["zeros"] - start)))
            elif "drip" in part:
                while not self.over:
                    for character in part["drip"]:
                        sock.sendall(character.encode("iso-8859-1"))
                        time.sleep(0.02)
            elif "wait" in part:
                self._readable(sock)
            elif "reset" in part:
                sock.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
                return
            elif "cut" in part:
                return
        if isinstance(sock, ssl.SSLSocket):
            sock.settimeout(5)
            sock = sock.unwrap()
        sock.shutdown(socket.SHUT_WR)
        self._readable(sock)                # so that data the client has not read is not lost


def main(command):
    request = json.load(sys.stdin)
    os.umask(0o022)
    web, *args = request["args"]
    with Servers(web) as servers:
        env = os.environ | servers.env | {"TMPDIR": os.path.abspath("tmp")}
        done = subprocess.run(command, input=json.dumps(request | {"args": servers.filled(args)}).encode(), env=env,
                              capture_output=True)
    sys.stderr.write(servers.blanked(done.stderr.decode("utf-8")))
    tag, _, results = servers.blanked(done.stdout.decode("utf-8")).partition("\n")
    if done.returncode or tag != "#json":
        sys.stderr.write(f"SETUP-FAILED: exit {done.returncode} {tag}\n")
        return 97
    log = json.dumps([servers.blanked(line) for line in servers.log], ensure_ascii=False, separators=(",", ":"))
    sys.stdout.write(f'#json\n{{"results":{results},"log":{log}}}')
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
