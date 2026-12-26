"""GitHub's answers served on this machine, for `run_case.py --served`; notes what is asked for.

The command gets no release source, so it uses the default one. Every HTTPS request goes to a proxy
here (the servers of `web.py`), which knows the listing of REPOSITORY, with the given releases, and
their assets in `source/<version>/`; any other host gets a 502. `requests.log` collects the server
and the request line of each request.
"""
import contextlib
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import web  # noqa: E402

PROXY_NAMES = ("http_proxy", "https_proxy", "all_proxy", "no_proxy")


def answer(status, headers="", body=""):
    return [f"HTTP/1.1 {status}\r\n{headers}Content-Length: {len(body)}\r\nConnection: close\r\n\r\n{body}"]


def servers(repository, versions):
    listing, files = [], {}
    for version in versions:
        names = ("SHA256SUMS", f"workflow-{version}.tar.gz", f"workflow-{version}.manifest.json")
        listing.append({"tag_name": f"v{version}", "immutable": True, "assets": [{"name": name} for name in names]})
        for name in names:
            files[f"/RodrigoFAbreu/workflow/releases/download/v{version}/{name}"] = answer(
                "302 Found", f"Location: https://release-assets.githubusercontent.com/{version}/{name}\r\n")
    hosts = {"api.github.com:443": "api", "github.com:443": "hub", "release-assets.githubusercontent.com:443": "assets"}
    return {"p": {"proxy": hosts},
            "api": {"tls": "server", "routes": {f"/repos/{repository}/releases?per_page=100": answer("200 OK", body=json.dumps(listing))}},
            "hub": {"tls": "server", "routes": files}, "assets": {"tls": "server", "folder": "source"}}


@contextlib.contextmanager
def github(repository, versions, env):
    """The environment for a command that uses the default source, while the servers run."""
    env = {name: value for name, value in env.items()
           if name.lower() not in PROXY_NAMES and name != "WORKFLOW_MANAGER_RELEASE_SOURCE"}
    with web.Servers({"servers": servers(repository, versions.split(","))}) as running:
        yield env | {"https_proxy": f"http://127.0.0.1:{running.ports['p']}", "SSL_CERT_FILE": str(web.TLS / "ca.pem")}
    with open("requests.log", "a", encoding="utf-8") as log:
        for line in running.log:
            server, method, *rest = running.blanked(line).split(" ")
            if method == "GET":
                log.write(f"{server} {method} {rest[0]}\n")
