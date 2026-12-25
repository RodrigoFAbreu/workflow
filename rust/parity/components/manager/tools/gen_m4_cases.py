#!/usr/bin/env python3
"""Write the m4-* cases: the transfers from a URL of `source.py`, over the servers of `fixtures/web.py`.

    gen_m4_cases.py           write every case.json and input tree
    gen_m4_cases.py --check   exit 1 when the committed ones differ

It never touches expected/: record a new case with `parity.py record`. No case depends on how fast
it runs: where a time limit is what matters, the server waits for the client to give up.
"""
import json
import sys

import gen_m3_cases as m3
from gen_m3_cases import NEW, OLD, call, sh

FOUND = {}
SHIM = ["{PYTHON}", "{COMPONENT}/fixtures/web.py", "{RUST_TARGET}/workflow-manager-parity-shim"]
HTTP, HTTPS = "http://127.0.0.1:@a@/{version}", "https://127.0.0.1:@a@/{version}"
PATH = "/1.0.0/x"
DEFAULT = "https://github.com/RodrigoFAbreu/workflow/releases/download/v{version}/"
CA = {"SSL_CERT_FILE": "@tls@/ca.pem"}
MIB = 1 << 20


def run(label, servers, *steps, env=None, releases=(), files=None, web=None, defect=None, closed=False, **fields):
    """One run. `closed`: it depends on permissions, which root does not have."""
    name = f"m4-{label}"
    assert name not in FOUND, name
    defaults = {"start": m3.START, "listing": ":", "finally": m3.FINALLY, "root": "cache", "source": HTTP,
                "pins": "pins.json", "discover": True} | fields
    tree = {"pins.json": m3.NO_PINS.encode(), "tmp/.keep": b""}
    for version in releases:
        tree |= m3.package(version)
    spec = {"id": name, "kind": "function",
            "function": {"python": "transport_wrappers.run", "rust_op": "transport.run", "rust_shim": SHIM},
            "args": [{"servers": servers, "env": env or {}, **(web or {})}, defaults, [*steps, sh(":")]], "cwd_tree": True}
    if defect:
        spec["defect"] = defect
    if closed:
        spec["chmod"] = {"pins.json": "0o644"}
    FOUND[name] = spec, tree | (files or {})


def read(source=HTTP, **fields):
    return call("read", "1.0.0", source=source, **{"name": "x", "cap": 100} | fields)


def fetch(source=HTTP, **fields):
    return call("fetch", "1.0.0", name="x", dest="out", source=source, **fields)


GOT = sh("cat out 2>/dev/null; rm -f out")
BOTH = (read(), fetch(), GOT)


def answer(status="200 OK", body="hello", length=True, version="1.1", **headers):
    lines = [f"HTTP/{version} {status}", *(f"{name.replace('_', '-')}: {value}" for name, value in headers.items())]
    if length:
        lines.append(f"Content-Length: {len(body)}")
    return "\r\n".join([*lines, "", body])


def redirect(to, status="302 Found", **headers):
    return [answer(status, "", Location=to, **headers)]


def at(answers, **routes):
    """One server, whose answer to the first request is `answers`."""
    return {"a": {"routes": {PATH: answers, **{f"/{path}": to for path, to in routes.items()}}}}


def chunked(*parts, end="0\r\n\r\n", **headers):
    return answer(body="".join(f"{len(part):x}\r\n{part}\r\n" for part in parts) + end, length=False,
                  Transfer_Encoding="chunked", **headers)


# ------------------------------------------------------------------ answers

def answers():
    def got(label, *parts, steps=BOTH, **extra):
        run(f"answer-{label}", at(list(parts)), *steps, **extra)

    got("good", answer(), web={"agent": True}, defect="DIV-HTTP-USER-AGENT")
    got("empty", answer(body=""))
    got("no-length", answer(length=False))
    got("http-1.0", answer(version="1.0"))
    got("slow", answer(length=False, body=""), "hel", "lo")
    got("chunked", chunked("hel", "lo"))
    got("chunked-trailer", chunked("hello", end="0\r\nX: y\r\n\r\n"))
    got("chunked-short", answer(length=False, Transfer_Encoding="chunked", body="5\r\nhel"))
    got("chunked-short-later", chunked("hel", end="5\r\nlo"), steps=(fetch(), GOT), defect="DIV-HTTP-MALFORMED")
    got("chunked-without-end", chunked("hello", end=""), defect="DIV-HTTP-MALFORMED")
    got("chunked-malformed", chunked("hello", end="zz\r\n"), defect="DIV-HTTP-MALFORMED")
    got("chunked-http-1.0", chunked("hello", version="1.0"), defect="DIV-HTTP-UNUSUAL")
    got("chunked-no-content", chunked("hello", status="204 No Content"), defect="DIV-HTTP-UNUSUAL")
    got("early-hints", "HTTP/1.1 103 Early Hints\r\n\r\n", answer(), defect="DIV-HTTP-UNUSUAL")
    got("many-headers", answer(**{f"X_{number}": "y" for number in range(101)}), defect="DIV-HTTP-UNUSUAL")
    got("gzip", answer(body="\x1f as it is", Content_Encoding="gzip"))
    got("continue", "HTTP/1.1 100 Continue\r\n\r\n", answer())
    got("length-too-small", answer(length=False, body="hello", Content_Length=3))
    got("length-too-large", answer(length=False, body="hello", Content_Length=9))
    got("length-malformed", answer(length=False, body="hello", Content_Length="x"), defect="DIV-HTTP-MALFORMED")
    for label, lines in (("header-folded", "X-A: b\r\n c"), ("header-space-before-colon", "X-A : b"), ("header-control", "X-A: a\x01b"),
                         ("length-twice", "Content-Length: 3")):
        got(label, f"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n{lines}\r\n\r\nhello", defect="DIV-HTTP-MALFORMED")
    got("headers-over-64k", answer(X="a" * 33000, Y="a" * 33000), defect="DIV-HTTP-MALFORMED")
    got("blank-line-first", "\r\n" + answer(), defect="DIV-HTTP-MALFORMED")
    got("not-http", "hello\r\n\r\n", defect="DIV-HTTP-MALFORMED")
    got("cut-in-headers", "HTTP/1.1 200 OK\r\nContent-Le", defect="DIV-HTTP-MALFORMED")
    got("nothing", {"cut": True})
    got("reset", {"reset": True})
    got("reset-in-body", answer(length=False, body="hel"), {"reset": True}, steps=(read(),))
    reset = {"reset": True}
    got("reset-before-length", answer(length=False, body="hel", Content_Length=9), reset, steps=(read(),))
    got("reset-before-length-fetch", answer(length=False, body="hel", Content_Length=9), reset, steps=(fetch(), GOT))
    got("reset-before-body", answer(length=False, body="", Content_Length=9), reset)
    got("reset-after-length", answer(), reset)
    got("reset-in-headers", "HTTP/1.1 200 OK\r\nContent-Le", reset)
    for label, body in (("in-a-chunk", "5\r\nhel"), ("after-a-chunk", "5\r\nhello\r\n"), ("in-the-trailer", "5\r\nhello\r\n0\r\n")):
        got(f"reset-{label}", answer(length=False, Transfer_Encoding="chunked", body=body), reset)
    for status in ("201 Created", "204 No Content", "206 Partial Content", "300 Multiple Choices", "304 Not Modified",
                   "400 Bad Request", "401 Unauthorized", "403 Forbidden", "404 Not Found", "410 Gone",
                   "429 Too Many Requests", "500 Internal Server Error", "503 Service Unavailable"):
        got(f"status-{status[:3]}", answer(status, body="" if status[:3] in ("204", "304") else "hello"))
    got("status-own-words", answer("404 Gone Fishing"), defect="DIV-HTTP-REASON")
    got("status-unknown", answer("599 Odd"), defect="DIV-HTTP-REASON")
    got("at-the-cap", answer(body="x" * 100))
    for label, extra in (("", {}), ("-no-length", {"length": False})):
        got(f"over-the-cap{label}", answer(body="x" * 101, **extra))
        got(f"far-over-the-cap{label}", answer(body="x" * 5000, **extra))
    got("over-the-cap-chunked", chunked("x" * 60, "x" * 60))
    got("length-lies-large", answer(length=False, body="hello", Content_Length=10 ** 12))
    whole = sh("stat -c %s out 2>/dev/null; rm -f out")
    for label, size in (("at", 64 * MIB), ("over", 64 * MIB + 1)):
        for form, header in (("", {"Content_Length": size}), ("-no-length", {})):
            got(f"fetch-{label}-the-limit{form}", answer(body="", length=False, **header), {"zeros": size}, steps=(fetch(), whole))
    run("refused", {"a": {"closed": True}}, *BOTH)


# ---------------------------------------------------------------- redirects

def chain(count):
    hops = {f"r{number}": redirect(f"/r{number + 1}") for number in range(1, count)}
    return at(redirect("/r1"), **hops, **{f"r{count}": [answer()]})


def redirects():
    def to(label, target, status="302 Found", steps=BOTH, defect=None, **routes):
        run(f"redirect-{label}", at(redirect(target, status), **(routes or {"y": [answer()]})), *steps, defect=defect)

    for status in ("301 Moved Permanently", "302 Found", "303 See Other", "307 Temporary Redirect", "308 Permanent Redirect"):
        to(status[:3], "/y", status)
    to("305", "/y", "305 Use Proxy")
    good = [answer()]
    to("relative", "y", **{"1.0.0/y": good})
    to("up", "../y")
    to("query", "?a=b", **{"1.0.0/x?a=b": good})
    to("protocol-relative", "//127.0.0.1:@a@/y")
    to("absolute", "HTTP://127.0.0.1:@a@/y")
    to("localhost", "http://localhost:@a@/y")
    to("no-path", "http://127.0.0.1:@a@", **{"": good})
    to("space", "/a b", **{"a%20b": good})
    to("latin-1", "/\u00e9", **{"%E9": good})
    to("fragment", "/y#z")
    to("empty", "")
    for label, target in {"other-host": "http://evil.invalid/y", "other-host-relative": "//evil.invalid/y",
                          "private": "http://10.0.0.1/y", "unspecified": "http://0.0.0.0:@a@/y",
                          "file": "file:///etc/hostname", "ftp": "ftp://evil.invalid/y", "script": "javascript:x",
                          "data": "data:,x", "brackets": "http://[::1", "port": "http://127.0.0.1:x/y",
                          "like-loopback": "http://127.0.0.1.evil.invalid/y",
                          "like-localhost": "http://localhost.evil.invalid/y"}.items():
        to(f"to-{label}", target)
    to("to-ftp-root", "ftp://evil.invalid", defect="DIV-HTTP-URL")
    run("redirect-second-to-other-host", at(redirect("/y"), y=redirect("http://evil.invalid/z")), *BOTH)
    run("redirect-no-location", at([answer("302 Found", "")]), *BOTH)
    run("redirect-uri", at([answer("302 Found", "", URI="/y")], y=good), *BOTH)
    run("redirect-five", chain(5), *BOTH)
    run("redirect-six", chain(6), *BOTH)
    run("redirect-loop", at(redirect(PATH)), *BOTH)
    run("redirect-loop-of-two", at(redirect("/y"), y=redirect(PATH)), *BOTH)
    run("redirect-to-missing", at(redirect("/z")), *BOTH)
    run("redirect-with-body", at([answer("302 Found", "moved", Location="/y")], y=good), *BOTH)
    run("redirect-with-short-body", at([answer("302 Found", "mov", length=False, Location="/y", Content_Length=9)], y=good),
        *BOTH, defect="DIV-HTTP-REDIRECT-BODY")
    run("redirect-with-reset-body", at([answer("302 Found", "mov", length=False, Location="/y", Content_Length=9), {"reset": True}],
                                       y=good), *BOTH, defect="DIV-HTTP-REDIRECT-BODY")
    run("redirect-to-closed", {**at(redirect("http://127.0.0.1:@b@/y")), "b": {"closed": True}}, *BOTH)
    run("redirect-to-other-server", {**at(redirect("http://127.0.0.1:@b@/y")), "b": {"routes": {"/y": good}}}, *BOTH)

    secure = (read(HTTPS), fetch(HTTPS), GOT)
    for label, target, defect in (("http", "http://127.0.0.1:@b@/y", None), ("other-http", "http://evil.invalid/y", None),
                                  ("file", "file:///etc/hostname", None), ("ftp", "ftp://evil.invalid/y", None)):
        servers = at(redirect(target))
        servers["a"]["tls"] = "server"
        run(f"redirect-https-to-{label}", {**servers, "b": {"routes": {"/y": good}}}, *secure, env=CA, defect=defect)
    secured = {"tls": "server", "routes": {PATH: redirect("//127.0.0.1:@a@/y"), "/y": good}}
    run("redirect-https", {"a": secured}, *secure, env=CA)
    run("redirect-http-to-https", {**at(redirect("https://127.0.0.1:@b@/y")), "b": secured}, *BOTH, env=CA)
    run("redirect-up-and-down", {**at(redirect("https://127.0.0.1:@b@/z"), y=good),
                                 "b": {"tls": "server", "routes": {"/z": redirect("http://127.0.0.1:@a@/y")}}}, *BOTH, env=CA)


# ------------------------------------------------------------------- limits

def limits():
    """The logs are left out: how far a request got is a matter of time."""
    quiet = {"quiet": True}
    slow = {"says-nothing": [{"wait": True}], "cut-status": ["HTTP/1.1 2", {"wait": True}],
            "drips-headers": ["HTTP/1.1 200 OK\r\nX: ", {"drip": "x"}],
            "drips-header-lines": ["HTTP/1.1 200 OK\r\n", {"drip": "X: y\r\n"}],
            "stops-in-body": [answer(length=False, body="hel", Content_Length=9), {"wait": True}],
            "drips-body": [answer(length=False, body=""), {"drip": "\0"}],
            "drips-chunks": [answer(length=False, body="", Transfer_Encoding="chunked"), {"drip": "1\r\nx\r\n"}],
            "redirect-then-nothing": redirect("/y")}
    for label, parts in slow.items():
        run(f"deadline-{label}", at(parts, y=[{"wait": True}]), read(seconds=2, cap=10 ** 6), web=quiet)
    run("deadline-no-connection", {"a": {"full": True}}, read(seconds=2), web=quiet)
    run("deadline-no-handshake", at([]), read("https://127.0.0.1:@a@/{version}", seconds=2), web=quiet)
    run("deadline-passed", at([answer()]), read(seconds=0), call("listing", seconds=0), read("file:///none/{version}", seconds=0))
    run("deadline-listing", {"p": {"proxy": {"api.github.com:443": ["HTTP/1.1 200", {"drip": " "}]}}},
        call("listing", source=DEFAULT, seconds=2), env={"https_proxy": "http://127.0.0.1:@p@"}, web=quiet)
    run("request-bound", at([{"wait": True}]), read(seconds=60), web=quiet)
    for label in ("says-nothing", "stops-in-body"):
        run(f"fetch-{label}", at(slow[label]), fetch(), web=quiet, timeout=1)
    run("fetch-no-connection", {"a": {"full": True}}, fetch(), web=quiet, timeout=1)


# --------------------------------------------------------------------- TLS

def tls():
    def server(certificate="server", parts=None):
        return {"a": {"tls": certificate, "routes": {PATH: parts or [answer()]}}}

    steps, text = (read(HTTPS), fetch(HTTPS), GOT), "DIV-HTTP-FAILURE-TEXT"
    run("tls-good", server(), *steps, env=CA)
    run("tls-localhost", server(), read(HTTPS.replace("127.0.0.1", "localhost")), env=CA)
    run("tls-expired", server("expired"), *steps, env=CA, defect=text)
    run("tls-wrong-name", server("wrong-name"), *steps, env=CA, defect=text)
    run("tls-unknown-authority", server(), *steps, env={"SSL_CERT_FILE": "@tls@/other-ca.pem"}, defect=text)
    off = {"PYTHONHTTPSVERIFY": "0", "NODE_TLS_REJECT_UNAUTHORIZED": "0", "SSL_VERIFY": "0", "GIT_SSL_NO_VERIFY": "1",
           "CURL_INSECURE": "1", "REQUESTS_CA_BUNDLE": "", "WORKFLOW_MANAGER_INSECURE": "1"}
    for certificate in ("expired", "wrong-name"):
        run(f"tls-no-switch-{certificate}", server(certificate), *steps, env=CA | off, defect=text)
    old = {"a": server()["a"] | {"ciphers": "ECDHE-ECDSA-AES128-SHA256:ECDHE-RSA-AES128-SHA256"}}
    run("tls-old-ciphers", old, *steps, env=CA, defect="DIV-HTTP-TLS")
    run("tls-no-tls", at([answer()]), read(HTTPS, seconds=2), web={"quiet": True})
    run("tls-cut", server(parts=[answer(length=False), {"cut": True}]), *steps, env=CA)
    run("tls-cut-with-length", server(parts=[answer(length=False, Content_Length=9), {"cut": True}]), *steps, env=CA)
    run("tls-reset", server(parts=[answer(length=False), {"reset": True}]), *steps, env=CA)
    run("tls-reset-with-length", server(parts=[answer(length=False, Content_Length=9), {"reset": True}]), *steps, env=CA)


# ------------------------------------------------------------------ proxies

def proxies():
    behind = {"release.invalid:443": "a", "127.0.0.1:@a@": "b", "refuses.invalid:443": ["HTTP/1.1 407 Proxy Authentication Required\r\n\r\n"],
              "resets.invalid:443": [{"reset": True}], "closes.invalid:443": [{"cut": True}], "away.invalid:443": "c"}
    servers = {"p": {"proxy": behind}, "a": {"tls": "server", "routes": {PATH: [answer()]}}, "b": {"routes": {PATH: [answer()]}},
               "c": {"tls": "server", "routes": {PATH: redirect("http://evil.invalid/y")}}}
    proxy = {**CA, "https_proxy": "http://user:pass@127.0.0.1:@p@", "http_proxy": "http://127.0.0.1:@p@"}

    def through(label, host, env=proxy, defect="DIV-HTTP-FAILURE-TEXT"):
        source = f"https://{host}.invalid/{{version}}"
        run(f"proxy-{label}", servers, read(source), fetch(source), GOT, env=env, defect=defect)

    through("wrong-name", "release")            # the certificate is not for that name
    through("refuses", "refuses")
    through("resets", "resets", defect=None)
    through("closes", "closes")
    through("bad-gateway", "unknown")
    run("proxy-closed", {"p": {"closed": True}}, read("https://release.invalid/{version}"), env=proxy)
    plain = at([answer()])
    http = {"http_proxy": "http://127.0.0.1:@p@"}
    run("proxy-http", {**plain, "p": {"proxy": {"127.0.0.1:@a@": "a"}}}, *BOTH, env=http, defect="DIV-HTTP-PROXY-TUNNEL")
    run("proxy-http-redirect-to-other-host",
        {**at(redirect("http://evil.invalid/y")), "p": {"proxy": {"127.0.0.1:@a@": "a", "evil.invalid": "a"}}}, *BOTH, env=http,
        defect="DIV-HTTP-PROXY-TUNNEL")
    for label, value in {"host": "127.0.0.1", "all": "*", "list": "example.invalid, 127.0.0.1"}.items():
        run(f"proxy-no-proxy-{label}", {**plain, "p": {"proxy": {}}}, *BOTH, env=http | {"no_proxy": value})
    run("proxy-other-scheme", {**plain, "p": {"proxy": {}}}, *BOTH, env={"https_proxy": "http://127.0.0.1:@p@"})
    run("proxy-for-all", {**plain, "p": {"proxy": {}}}, *BOTH, env={"all_proxy": "http://127.0.0.1:@p@"})
    run("proxy-socks", plain, *BOTH, env={"http_proxy": "socks5://127.0.0.1:1"}, defect="DIV-HTTP-FAILURE-TEXT")
    run("proxy-malformed", plain, *BOTH, env={"http_proxy": "http:/x"}, defect="DIV-HTTP-FAILURE-TEXT")
    run("proxy-for-files", plain, sh("mkdir -p f:/1.0.0; echo x > f:/1.0.0/x"), read("file:f://{version}"),
        env={"file_proxy": "http://127.0.0.1:@a@"}, defect="DIV-FILE-PROXY")


# --------------------------------------------------------------------- URLs

def urls():
    def ask(label, source, defect=None, **servers):
        run(f"url-{label}", servers or at([answer()]), read(source), fetch(source), GOT, defect=defect)

    for label, source in {
            "other-host": "http://evil.invalid/{version}", "user": "http://127.0.0.1@evil.invalid/{version}",
            "ftp": "ftp://127.0.0.1/{version}", "data": "data://,{version}", "upper": "HTTP://127.0.0.1:@a@/{version}",
            "leading-space": " http://127.0.0.1:@a@/{version}", "no-host": "https:///{version}", "no-host-query": "https://?{version}",
            "port": "https://127.0.0.1:x/{version}", "password": "https://u:p@127.0.0.1/{version}",
            "space-in-host": "https://a b/{version}", "space": "http://127.0.0.1:@a@/a b/{version}",
            "tab": "http://127.0.0.1:@a@/a\t/{version}", "latin-1": "http://127.0.0.1:@a@/\u00e9/{version}",
            "wide": "http://127.0.0.1:@a@/\u20ac\u00e9/{version}", "wide-query": "http://127.0.0.1:@a@?\u00e9{version}",
            "fragment": "http://127.0.0.1:@a@/1.0.0/x#{version}", "query": "http://127.0.0.1:@a@/{version}?a=b",
            "escapes": "http://127.0.0.1:@a@/a%20b%zz/../{version}", "short-address": "http://127.1:@a@/{version}",
            "brackets": "http://[::1/{version}"}.items():
        ask(label, source)
    ask("quotes", 'http://127.0.0.1:@a@/"<>`{version}', "DIV-HTTP-URL")


def files():
    start = ("mkdir -p 'f:/1.0.0/d' 'f/a b:/1.0.0'; printf hello | tee f:/1.0.0/x > 'f/a b:/1.0.0/x'; "
             "printf s > f:/1.0.0/s; chmod 0 f:/1.0.0/s")

    def ask(label, source, closed=False, **fields):
        run(f"file-{label}", {}, sh(start), read(source) | fields, fetch(source) | fields, GOT, closed=closed)

    here = "file:f://{version}"
    ask("good", here)
    ask("space", "file:f/a b://{version}")
    ask("escaped", "file:f/a%20b://{version}")
    ask("directory", here, name="d")
    ask("closed", here, name="s", closed=True)
    ask("cap", here, cap=4)
    ask("query", "file:f?://{version}")
    ask("missing", "file:///none//a/{version}")
    ask("localhost", "file://localhost/none/{version}")
    ask("address", "file://::1/{version}")
    ask("nul", "file:///a%00/{version}")
    ask("odd-escapes", "file:///none/%ff%zz%4/{version}")
    run("file-endless", {}, read("file:///dev/zero?{version}"), fetch("file:///dev/zero?{version}"), sh("rm -f out"))


# ------------------------------------------------------------- whole releases

def releases():
    """The Manager's own work over a server: the listing, the walk of the chooser and the cache."""
    def asset(version, name):
        return f"workflow-{version}.{name}" if name != "SHA256SUMS" else name

    names = ("SHA256SUMS", "tar.gz", "manifest.json")

    def github(*versions, **changes):
        """GitHub as it answers: the listing, and each download as a redirect to another host."""
        entries = [{"tag_name": f"v{version}", "immutable": True, "assets": [{"name": asset(version, name)} for name in names]}
                   for version in versions]
        files = {f"/RodrigoFAbreu/workflow/releases/download/v{version}/{asset(version, name)}":
                 redirect(f"https://release-assets.githubusercontent.com/{version}/{asset(version, name)}")
                 for version in versions for name in names}
        listing = {"/repos/parity/synthetic/releases?per_page=100": [answer(body=json.dumps(entries))]} | changes
        hosts = {"api.github.com:443": "api", "github.com:443": "hub", "release-assets.githubusercontent.com:443": "assets"}
        return {"p": {"proxy": hosts}, "api": {"tls": "server", "routes": listing}, "hub": {"tls": "server", "routes": files},
                "assets": {"tls": "server", "folder": "source"}}

    look = {"listing": m3.LISTING, "source": DEFAULT, "env": CA | {"https_proxy": "http://127.0.0.1:@p@"}}
    run("github", github(OLD, NEW), call("listing"), call("choose"), call("choose", floor=NEW), call("ensure", OLD),
        call("resolve", NEW), call("choose"), releases=(OLD, NEW), **look)
    run("github-choose-first", github(OLD, NEW), call("choose", take=1), releases=(OLD, NEW), **look)
    run("github-candidate-missing", github(OLD, "90.3.0"), call("choose"), call("resolve", "90.3.0"), releases=(OLD,), **look)
    listing = "/repos/parity/synthetic/releases?per_page=100"
    run("github-limited", github(OLD, **{listing: [answer("403 Forbidden", "slow down")]}), call("listing"),
        call("choose", local=["1.0.0"]), **look)
    run("github-listing-elsewhere", github(OLD, **{listing: redirect("http://evil.invalid/")}), call("listing"),
        call("choose", local=["1.0.0"]), **look)
    run("github-listing-long", github(OLD, **{listing: [answer(body="", length=False), {"zeros": 8 * MIB + 1}]}), call("listing"),
        call("choose", local=["1.0.0"]), **look)

    mirror = {"a": {"folder": "source"}}
    run("mirror", mirror, call("listing"), call("choose"), call("inspect", OLD), call("ensure", OLD), call("resolve", OLD),
        releases=(OLD,), listing=m3.LISTING)
    archive, sums = f"/{OLD}/workflow-{OLD}.tar.gz", f"/{OLD}/SHA256SUMS"
    for label, path, parts in (
            ("archive-missing", archive, [answer("404 Not Found")]), ("archive-reset", archive, [{"reset": True}]),
            ("archive-short", archive, [answer(length=False, body="hel", Content_Length=99)]),
            ("archive-elsewhere", archive, redirect("http://evil.invalid/")),
            ("archive-large", archive, [answer(body="", length=False), {"zeros": 64 * MIB + 1}]),
            ("sums-missing", sums, [answer("500 Internal Server Error")]), ("sums-empty", sums, [answer(body="")])):
        run(f"mirror-{label}", {"a": {"folder": "source", "routes": {path: parts}}}, call("ensure", OLD), call("inspect", OLD),
            releases=(OLD,), listing=m3.LISTING)
    # The server stops after the first resolve: its entry is served, and nothing else.
    run("mirror-stopped", {"a": {"folder": "source", "connections": 5}}, call("resolve", OLD), call("resolve", OLD),
        call("resolve", NEW), call("ensure", OLD), releases=(OLD, NEW), listing=m3.LISTING)
    run("mirror-closed", {"a": {"closed": True}}, call("ensure", OLD), call("choose", local=["1.0.0"]))


GROUPS = (answers, redirects, limits, tls, proxies, urls, files, releases)

if __name__ == "__main__":
    sys.exit(m3.main("m4", GROUPS, FOUND))
