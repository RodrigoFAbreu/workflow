#!/usr/bin/env python3
"""Records what CPython 3.14's urllib decides about redirects and proxies.

Writes testdata/urllib/{redirects,chains,proxies}.txt, which src/https/tests/tables.rs
compares with the Rust rules. Nothing is sent: the handlers run against fake responses.

    python3 tools/gen_urllib_tables.py --write | --check

A record is a block of `key value` lines ended by an empty line. Bytes outside printable
ASCII, and the backslash, are written `\\xNN`.
"""
import base64
import http.client
import io
import ipaddress
import os
import sys
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path
from unittest import mock

OUT = Path(__file__).resolve().parents[1] / "testdata/urllib"


class Refused(Exception):
    pass


class ManagerRedirectHandler(urllib.request.HTTPRedirectHandler):
    """The Workflow Manager's `_RedirectHandler` and `_check_url`, reduced to the decision."""
    max_redirections = 5

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        old = urllib.parse.urlsplit(req.full_url).scheme
        new = urllib.parse.urlsplit(newurl)
        if old == "https" and new.scheme != "https":
            raise Refused("drops-https")
        if new.scheme != "https" and not (new.scheme == "http" and loopback(new.hostname)):
            raise Refused("plain-http" if new.scheme == "http" else "scheme")
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def loopback(host):
    if not host:
        return False
    if host.lower() == "localhost":
        return True
    try:
        return ipaddress.ip_address(host).is_loopback
    except ValueError:
        return False


HANDLERS = {"urllib": urllib.request.HTTPRedirectHandler, "manager": ManagerRedirectHandler}


def esc(text):
    data = text.encode() if isinstance(text, str) else text
    return "".join(chr(b) if 0x20 <= b < 0x7F and b != 0x5C else f"\\x{b:02X}" for b in data)


def block(**fields):
    return "".join(f"{key} {value}\n" for key, value in fields.items()) + "\n"


# -- one redirect -----------------------------------------------------------

def redirect(rules, method, base, status, raw_headers):
    handler = HANDLERS[rules]()
    handler.parent = mock.Mock(open=lambda new, timeout: new)
    data = b"body" if method == "POST" else None
    request = urllib.request.Request(base, data=data, headers={"Content-Type": "text/plain"})
    request.timeout = 1
    headers = http.client.parse_headers(io.BytesIO(raw_headers + b"\r\n"))
    follow = getattr(handler, f"http_error_{status}", None)
    if follow is None:
        return "respond"
    try:
        new = follow(request, io.BytesIO(), status, "Moved", headers)
    except urllib.error.HTTPError as exc:
        return "refuse scheme" if "is not allowed" in str(exc.msg) else "respond"
    except Refused as exc:
        return f"refuse {exc}"
    except ValueError:
        return "refuse target"
    if new is None:
        return "respond"
    assert new.get_method() == "GET" and new.data is None and not new.has_header("Content-type")
    if new.type == "ftp":
        return "follow-ftp"
    if not new.host:
        return "refuse target"  # `URLError: no host given`, before anything is sent
    connection = {"http": http.client.HTTPConnection,
                  "https": http.client.HTTPSConnection}[new.type]
    try:
        there = connection(new.host)
        there._validate_path(new.selector)
    except http.client.InvalidURL:
        return "refuse target"
    return f"follow {new.type} {esc(there.host)} {there.port} {esc(new.selector or '/')} {esc(new.full_url)}"


BASE = "https://a.example/x/y/z?q=1"
LOCATIONS = [
    b"https://b.example/n", b"https://b.example", b"https://b.example?x=1", b"https://b.example#f",
    b"https://A.Example:443/n", b"https://a.example:8443/n", b"https://b.example:/n",
    b"http://a.example/n", b"http://localhost/n", b"http://LOCALHOST:81/n", b"http://127.0.0.1/n",
    b"http://127.9.9.9:8/n", b"http://127.1/n", b"http://[::1]/n", b"http://[::1]:8080/n",
    b"http://[::2]/n", b"http://[::ffff:127.0.0.1]/n", b"http://[::ffff:8.8.8.8]/n",
    b"http://localhost.evil.example/n", b"HTTPS://b.example/n", b"//b.example/n", b"//b.example",
    b"/n", b"n", b"./n", b"../n", b"../../n", b"../../../../n", b"..", b".", b"../", b"./", b"n/",
    b"a//b", b"a/./b/../c", b"/a//b", b"/a/../b", b"/..", b"/.", b"?p=2", b"?", b"#f", b"#", b"",
    b"n?", b"n?#", b"n#", b"n;p", b"n;", b"n;;", b"/a;p/b;", b";", b";p", b"a b", b"a%20b", b"a\tb",
    b"  /lead", b"/x\"<>`{}|^y", b"/%zz", b"/\xe9", b"/\xc3\xa9?\xc3\xa9#\xc3\xa9", b"/\x01\x7f",
    b"https:/n", b"https:n", b"https:///n", b"https:", b"http:/n", b"http:n", b"https://:80/n",
    b"ftp://b.example/n", b"file:///etc/passwd", b"javascript:alert(1)", b"data:,x", b"a:b",
    b"1:b", b"n:", b":n", b"/n:80", b"https://b.example:x/n", b"https://b.example:80:80/n",
    b"https://b.example:99999/n",
    b"https://[::1/n", b"https://::1]/n", b"https://[b.example]/n", b"https://[127.0.0.1]/n",
    b"https://x[::1]/n", b"https://[::1]x/n", b"https://u:p@b.example/n", b"https://u@b.example/n",
    b"https://b.ex%61mple/n", b"https://b\xe9.example/n", b"https://b.example\\@c.example/n",
    b"https://b example/n", b"https://b.example/n?u=https://c.example/;x#/y",
]
BASES = [("http://localhost/x", b"n"), ("http://localhost", b"n"), ("http://localhost", b""),
         ("http://localhost?q", b"n"), ("http://localhost?q", b"#f"), ("http://localhost/a/", b"n"),
         ("http://localhost/a/", b".."), ("http://localhost/a//b", b"n"),
         ("http://localhost/a#f", b""), ("http://localhost/a#f", b"?r"),
         ("http://localhost/a/b;p?q#f", b"#g"), ("http://localhost/a", b"https://b.example/n"),
         ("http://localhost/a", b"http://b.example/n"), ("http://localhost/a", b"http:n"),
         ("http://localhost/a", b"http://[::ffff:8.8.8.8]/n")]


def redirects():
    cases = []
    for rules in HANDLERS:
        for location in LOCATIONS:
            cases.append((rules, "GET", BASE, 302, b"Location: " + location + b"\r\n"))
        for base, location in BASES:
            cases.append((rules, "GET", base, 302, b"Location: " + location + b"\r\n"))
        for method in ("GET", "POST"):
            for status in (300, 301, 302, 303, 304, 305, 306, 307, 308, 399, 200, 401):
                for location in (b"/n", b"http://b.example/n", b"file:///n"):
                    cases.append((rules, method, BASE, status, b"Location: " + location + b"\r\n"))
        # Python reads the target before it asks whether a POST is followed.
        cases.append((rules, "POST", BASE, 307, b"Location: https://[::1]x/n\r\n"))
        for headers in (b"", b"URI: /u\r\n", b"URI: /u\r\nLocation: /l\r\n",
                        b"Location: /1\r\nLocation: /2\r\n", b"LOCATION: /n\r\n"):
            cases.append((rules, "GET", BASE, 302, headers))
    for rules, method, base, status, headers in cases:
        yield block(rules=rules, method=method, base=base, status=status, headers=esc(headers),
                    want=redirect(rules, method, base, status, headers))


# -- a whole request --------------------------------------------------------

def chain(rules, after):
    """Requests until the end, where path `/n` redirects to `after(n)`; `None` answers 200."""
    count = 0

    class Fake(urllib.request.HTTPHandler):
        def http_open(self, req):
            nonlocal count
            count += 1
            target = after(int(req.selector[1:]))
            raw = b"\r\n" if target is None else f"Location: /{target}\r\n\r\n".encode()
            response = urllib.response.addinfourl(
                io.BytesIO(), http.client.parse_headers(io.BytesIO(raw)), req.full_url,
                200 if target is None else 302)
            response.msg = "m"
            return response

    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), Fake, HANDLERS[rules])
    try:
        opener.open("http://localhost/0", timeout=1).close()
        return f"done {count}"
    except urllib.error.HTTPError as exc:
        exc.close()
        return f"limit {count}"


def chains():
    for rules in HANDLERS:
        for cycle in range(1, 13):
            yield block(rules=rules, cycle=cycle, want=chain(rules, lambda n: (n + 1) % cycle))
        for length in range(0, 13):
            yield block(rules=rules, length=length,
                        want=chain(rules, lambda n: None if n == length else n + 1))


# -- the proxy --------------------------------------------------------------

def proxy(env, url):
    with mock.patch.dict(os.environ, env, clear=True):
        proxies = urllib.request.getproxies()
        request = urllib.request.Request(url)
        if request.type not in proxies:
            return "direct"
        restarted = []
        handler = urllib.request.ProxyHandler(proxies)
        handler.parent = mock.Mock(open=lambda req, timeout: restarted.append(req) or req)
        request.timeout = 1
        host = request.host
        try:
            handler.proxy_open(request, proxies[request.type], request.type)
        except ValueError:
            return "error"
    if request.host == host and not request._tunnel_host and not request.has_proxy():
        return "direct"
    if request.type not in ("http", "https"):
        return "error"
    # With a tunnel the proxy itself is spoken to in plain text, on HTTPSConnection's port.
    scheme = "http" if request._tunnel_host else request.type
    connection = (http.client.HTTPSConnection if request.type == "https"
                  else http.client.HTTPConnection)
    try:
        there = connection(request.host)
    except http.client.InvalidURL:
        return "error"
    if not there.host:
        return "error"
    auth = request.get_header("Proxy-authorization", "-").removeprefix("Basic ")
    if auth != "-":
        base64.b64decode(auth, validate=True)
    return f"proxy {scheme} {esc(there.host)} {there.port} {auth}"


HTTP, HTTPS = "http://a.example/", "https://a.example/"
P, Q = "http://p.example:3128", "http://q.example:3129"
SETTINGS = [
    "p.example", "p.example:3128", "http://p.example", "http://p.example/", P, P + "/x?y",
    "HTTP://p.example:3128", "https://p.example", "https://p.example:3128", "http:p.example",
    "http:/p.example", "//p.example:3128", "http://", "http://:3128", "http://p.example:",
    "http://p.example:x", "http://p.example:99999", "127.0.0.1:3128", "http://[::1]:3128",
    "http://[::1]", "[::1]:3128", "http://u:s@p.example:3128", "u:s@p.example:3128",
    "http://u@p.example:3128", "http://u:@p.example:3128", "http://:s@p.example:3128",
    "http://@p.example:3128", "http://u:s:t@p.example:3128", "http://u:s@t@p.example:3128",
    "http://u%40x:s%2F%3a%25@p.example:3128", "http://u:s/t@p.example:3128",
    "http://u:s/t@p.example:3128/x", "http://u:%C3%A9@p.example:3128", "http://u:%zz@p.example:3128",
    "http://p%2eexample:3128", "http://p.example%3a3128", "http://p.example:3128#f",
    "socks5://p.example:1080", "ftp://p.example:21", " http://p.example:3128",
]
NO_PROXY = [
    "a.example", ".a.example", "example", ".example", "ample", "A.EXAMPLE", "b.example",
    "b.example,a.example", " b.example , a.example ", "*", " *", "*,b", "*.example", "a.example:80",
    "a.example:8080", "x.a.example", "..example", ",,", ".", "a.example.", "0.0.0.0/0",
]
HOSTS = ["http://a.example:8080/", "http://A.Example/", "http://sub.a.example/", "http://xa.example/",
         "http://127.0.0.1/", "http://[::1]/", "http://[::1]:80/", "http://localhost/"]


def proxies():
    cases = []
    for setting in SETTINGS:
        for scheme, url in (("http", HTTP), ("https", HTTPS)):
            cases.append(({f"{scheme}_proxy": setting}, url))
    for no_proxy in NO_PROXY:
        for url in (HTTP, HTTPS, *HOSTS[:4]):
            cases.append(({"http_proxy": P, "https_proxy": P, "no_proxy": no_proxy}, url))
    for no_proxy in ("127.0.0.1", "127.0.0.0/8", "::1", "[::1]", "localhost", "1"):
        for url in HOSTS[4:]:
            cases.append(({"http_proxy": P, "no_proxy": no_proxy}, url))
    for no_proxy in (",", "b.example,", "example.", "example"):
        cases.append(({"http_proxy": P, "no_proxy": no_proxy}, "http://a.example./"))
    names = ["http_proxy", "HTTP_PROXY", "Http_Proxy", "http_PROXY", "https_proxy", "HTTPS_PROXY",
             "ALL_PROXY", "all_proxy", "ftp_proxy", "xhttp_proxy", "httpproxy", "_proxy", "PROXY"]
    for name in names:
        for url in (HTTP, HTTPS):
            cases.append(({name: P}, url))
            cases.append(({name: P, "REQUEST_METHOD": "GET"}, url))
    for env in (
            {"HTTP_PROXY": P, "http_proxy": Q}, {"http_proxy": Q, "HTTP_PROXY": P},
            {"HTTP_PROXY": P, "http_proxy": ""}, {"http_proxy": "", "HTTP_PROXY": P},
            {"HTTP_PROXY": P, "Http_Proxy": Q}, {"Http_Proxy": Q, "HTTP_PROXY": P},
            {"HTTP_PROXY": P, "Http_Proxy": ""},
            {"HTTP_PROXY": P, "http_proxy": Q, "REQUEST_METHOD": ""},
            {"HTTP_PROXY": P, "NO_PROXY": "a.example"},
            {"HTTP_PROXY": P, "NO_PROXY": "a.example", "no_proxy": "b.example"},
            {"HTTP_PROXY": P, "NO_PROXY": "a.example", "no_proxy": ""},
            {"HTTP_PROXY": P, "NO_PROXY": "a.example", "REQUEST_METHOD": "GET"},
            {"http_proxy": "http:/bad", "no_proxy": "a.example"},
            {"http_proxy": "http:/bad", "no_proxy": "*"},
            {"http_proxy": "socks5://p.example", "no_proxy": "a.example"},
            {}):
        for url in (HTTP, HTTPS):
            cases.append((env, url))
    for env, url in cases:
        lines = "".join(f"env {esc(name)}={esc(value)}\n" for name, value in env.items())
        yield lines + block(url=url, want=proxy(env, url))


def main():
    if sys.version_info[:2] != (3, 14):
        sys.exit("this needs CPython 3.14")
    if sys.argv[1:] not in (["--write"], ["--check"]):
        sys.exit(__doc__)
    stale = []
    for name, records in (("redirects", redirects), ("chains", chains), ("proxies", proxies)):
        path, text = OUT / f"{name}.txt", "".join(records())
        if sys.argv[1] == "--write":
            path.write_text(text, encoding="ascii")
        elif not path.exists() or path.read_text(encoding="ascii") != text:
            stale.append(path.name)
    if stale:
        sys.exit("stale: " + ", ".join(stale))


if __name__ == "__main__":
    main()
